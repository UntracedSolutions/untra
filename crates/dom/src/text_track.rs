// Copyright (C) 2011 Google Inc.  All rights reserved.
// Copyright (C) 2011, 2012, 2013 Apple Inc.  All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//     * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//     * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//     * Neither the name of Google Inc. nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/core/html/track/
//   text_track.cc, text_track_list.cc, text_track_cue.cc, text_track_cue_list.cc,
//   loadable_text_track.cc, html_track_element.cc, automatic_track_selection.cc,
//   vtt/vtt_cue.cc, vtt/vtt_parser.cc (VTTTreeBuilder), vtt/vtt_element.cc;
//   core/loader/text_track_loader.cc; core/html/media/html_media_element.cc (дорожки текста).

//! Дорожки текста медиа-элемента (HTML §4.8.11.11): `TextTrackList`, `TextTrack`,
//! `TextTrackCue`/`VTTCue`, `TextTrackCueList`, `TrackEvent`, `HTMLTrackElement.track`,
//! автоматический выбор дорожек (Blink `AutomaticTrackSelection`, предпочтение `kDefault`)
//! и загрузка `<track>` (`TextTrackLoader`; разбор WebVTT — `vtt.rs`). Временная шкала cues
//! (`CueTimeline`: активные cues, `enter`/`exit`/`cuechange`) — долг, см. `SPEC.md`.

use crate::{Dom, Window};
use crate::events::{self, Event, EventKind, Listeners, Target};
use crate::node::{self, Node, NodeKind, dom_err};
use crate::subresources::{self, Fetch};
use crate::vtt::{self, Settings, Token};
use std::cell::Cell;
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, AlignSetting, AutoKeyword, AutoKeywordOrDouble, BooleanOrEventListenerOptions,
    DirectionSetting, EventInit, RequestCredentials, RequestMode, RequestRedirect,
    EventTargetMethods, HTMLTrackElementMethods, TextTrackCueListMethods, TextTrackCueMethods, TextTrackKind,
    TextTrackListMethods, TextTrackMethods, TextTrackMode, TrackEventInit, TrackEventMethods, VTTCueMethods,
};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{AnyGc, Error, Fallible, Gc, GcCell, JsObject, Member, MemberVec, Root, Scope, Trace, Wrappable, WrapperSlot};
use untra_web::{NetRequest, Referrer, RequestSource};

thread_local! {
    /// Создавалась хоть одна дорожка `<track>`: только тогда вставка поддерева ищет в нём
    /// `<track>` для `ScheduleLoad` (Blink `InsertedInto` каждого узла поддерева).
    static SEEN: Cell<bool> = const { Cell::new(false) };
}

/// Blink `TextTrackMode`.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Disabled,
    Hidden,
    Showing,
}

/// Blink `V8TextTrackKind::Enum`.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Kind {
    #[default]
    Subtitles,
    Captions,
    Descriptions,
    Chapters,
    Metadata,
}

impl Kind {
    fn parse(s: &str) -> Option<Kind> {
        Some(match s {
            "subtitles" => Kind::Subtitles,
            "captions" => Kind::Captions,
            "descriptions" => Kind::Descriptions,
            "chapters" => Kind::Chapters,
            "metadata" => Kind::Metadata,
            _ => return None,
        })
    }
    fn idl(self) -> TextTrackKind {
        match self {
            Kind::Subtitles => TextTrackKind::Subtitles,
            Kind::Captions => TextTrackKind::Captions,
            Kind::Descriptions => TextTrackKind::Descriptions,
            Kind::Chapters => TextTrackKind::Chapters,
            Kind::Metadata => TextTrackKind::Metadata,
        }
    }
    fn from_idl(k: TextTrackKind) -> Kind {
        match k {
            TextTrackKind::Subtitles => Kind::Subtitles,
            TextTrackKind::Captions => Kind::Captions,
            TextTrackKind::Descriptions => Kind::Descriptions,
            TextTrackKind::Chapters => Kind::Chapters,
            TextTrackKind::Metadata => Kind::Metadata,
        }
    }
}

/// Blink `TextTrack::ReadinessState` (= `HTMLTrackElement::ReadyState`).
const NOT_LOADED: u16 = 0;
const LOADING: u16 = 1;
const LOADED: u16 = 2;
const FAILED: u16 = 3;

// --- TextTrackList ---------------------------------------------------------------------------

/// Флаги медиа-элемента, которые Blink держит на `HTMLMediaElement`.
#[derive(Clone, Copy, Default)]
struct ListState {
    /// Элемент создан разборщиком и ещё на стеке открытых (не `IsFinishedParsingChildren`).
    parsing: bool,
    /// Задача автоматического выбора поставлена (Blink `text_track_selection_task_handle_`).
    selection_task: bool,
}

/// HTML `TextTrackList` (Blink `TextTrackList`): дорожки `<track>` в порядке дерева, затем
/// добавленные `addTextTrack`.
#[derive(Trace)]
pub struct TextTrackList {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    owner: Member<Node>,
    /// Blink `element_tracks_`.
    element_tracks: MemberVec<TextTrack>,
    /// Blink `add_track_tracks_`.
    add_tracks: MemberVec<TextTrack>,
    #[no_trace]
    state: GcCell<ListState>,
}

impl Wrappable for TextTrackList {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "TextTrackList"
    }
}

impl TextTrackList {
    fn len(&self, cx: &Scope<'_, '_>) -> usize {
        self.element_tracks.len(cx) + self.add_tracks.len(cx)
    }
    fn nth<'s>(&self, cx: &Scope<'s, '_>, i: usize) -> Option<Gc<'s, TextTrack>> {
        let e = self.element_tracks.len(cx);
        if i < e { self.element_tracks.get(cx, i) } else { self.add_tracks.get(cx, i - e) }
    }
}

/// Индекс `t` в `v`.
fn position<'s, T: Trace + 'static>(cx: &Scope<'s, '_>, v: &MemberVec<T>, t: Gc<'s, T>) -> Option<usize> {
    (0..v.len(cx)).find(|&i| v.get(cx, i).is_some_and(|x| Gc::ptr_eq(x, t)))
}

/// Вставка `t` в `v` на место `at` (у `MemberVec` вставки нет: хвост снимается во временный
/// список в куче GC и возвращается после `t`).
fn insert_at<'s, T: Trace + 'static>(cx: &mut Scope<'s, '_>, v: &MemberVec<T>, at: usize, t: Gc<'s, T>) {
    if at >= v.len(cx) {
        v.push(cx, t);
        return;
    }
    let tail = Gc::new(cx, MemberVec::<T>::new());
    while v.len(cx) > at {
        let last = v.len(cx) - 1;
        if let Some(x) = v.get(cx, last) {
            tail.push(cx, x);
        }
        v.remove(cx, last);
    }
    v.push(cx, t);
    for i in (0..tail.len(cx)).rev() {
        if let Some(x) = tail.get(cx, i) {
            v.push(cx, x);
        }
    }
}

fn new_list<'s>(cx: &mut Scope<'s, '_>, owner: Gc<'s, Node>) -> Gc<'s, TextTrackList> {
    let l = Gc::new(
        cx,
        TextTrackList {
            wrapper: WrapperSlot::new(),
            listeners: MemberVec::new(),
            owner: Member::empty(),
            element_tracks: MemberVec::new(),
            add_tracks: MemberVec::new(),
            state: GcCell::new(ListState::default()),
        },
    );
    l.owner.set(cx, Some(owner));
    l
}

/// Blink `HTMLMediaElement::textTracks`: один список на элемент.
pub(crate) fn text_tracks<'s>(cx: &mut Scope<'s, '_>, media: Gc<'s, Node>) -> Gc<'s, TextTrackList> {
    let rare = media.ensure_rare(cx);
    if let Some(l) = rare.text_tracks.get(cx) {
        return l;
    }
    let l = new_list(cx, media);
    rare.text_tracks.set(cx, Some(l));
    l
}

fn list_of<'s>(cx: &mut Scope<'s, '_>, media: Gc<'s, Node>) -> Option<Gc<'s, TextTrackList>> {
    media.rare(cx)?.text_tracks.get(cx)
}

/// Blink `TextTrackList::Append`: дорожка `<track>` — на место по числу предыдущих
/// соседей-`<track>` (`TrackElementIndex`), дорожка `addTextTrack` — в конец; затем
/// задача `addtrack`.
fn append<'s>(cx: &mut Scope<'s, '_>, list: Gc<'s, TextTrackList>, track: Gc<'s, TextTrack>) {
    match track.element.get(cx) {
        Some(el) => {
            let mut index = 0;
            let mut s = el.prev_sibling(cx);
            while let Some(p) = s {
                if p.is_html_element("track") {
                    index += 1;
                }
                s = p.prev_sibling(cx);
            }
            insert_at(cx, &list.element_tracks, index, track);
        }
        None => list.add_tracks.push(cx, track),
    }
    track.list.set(cx, Some(list));
    schedule_track_event(cx, list, "addtrack", track);
}

/// Blink `TextTrackList::Remove`.
fn remove<'s>(cx: &mut Scope<'s, '_>, list: Gc<'s, TextTrackList>, track: Gc<'s, TextTrack>) {
    let v = if track.element.get(cx).is_some() { &list.element_tracks } else { &list.add_tracks };
    let Some(i) = position(cx, v, track) else { return };
    track.list.set(cx, None);
    v.remove(cx, i);
    schedule_track_event(cx, list, "removetrack", track);
}

/// Blink `TextTrackList::ScheduleTrackEvent`: `TrackEvent` создаётся сразу, отправляется
/// задачей (`EnqueueEvent`, `kMediaElementEvent`).
fn schedule_track_event<'s>(cx: &mut Scope<'s, '_>, list: Gc<'s, TextTrackList>, type_: &str, track: Gc<'s, TextTrack>) {
    let init = EventInit { bubbles: false, cancelable: false, composed: false };
    let e = Event::new(cx, EventKind::Track, type_.to_owned(), &init, true);
    e.set_related(cx, Some(track.into()));
    enqueue(cx, list, e);
}

/// Blink `TextTrackList::ScheduleChangeEvent`.
fn schedule_change<'s>(cx: &mut Scope<'s, '_>, list: Gc<'s, TextTrackList>) {
    let init = EventInit { bubbles: false, cancelable: false, composed: false };
    let e = Event::new(cx, EventKind::Event, "change".into(), &init, true);
    enqueue(cx, list, e);
}

fn enqueue<'s>(cx: &mut Scope<'s, '_>, list: Gc<'s, TextTrackList>, e: Gc<'s, Event>) {
    let (list, e) = (Root::new(list), Root::new(e));
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let (list, e) = (list.get(cx), e.get(cx));
        events::dispatch(cx, Target::Track(TrackTarget::List(list)), e, None);
        Ok(())
    });
}

impl TextTrackListMethods<Dom> for TextTrackList {
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.len(cx) as u32
    }
    fn indexed_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, TextTrack>> {
        this.nth(cx, index as usize)
    }
    fn get_track_by_id<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, id: String) -> Option<Gc<'s, TextTrack>> {
        for i in 0..this.len(cx) {
            let t = this.nth(cx, i)?;
            if track_id(cx, t) == id {
                return Some(t);
            }
        }
        None
    }
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

// --- TextTrack -------------------------------------------------------------------------------

#[derive(Clone, Default)]
struct TrackState {
    /// Вид, метка и язык дорожки `addTextTrack` (у `<track>` — из атрибутов).
    kind: Kind,
    label: String,
    language: String,
    mode: Mode,
    readiness: u16,
    /// Blink `has_been_configured_`.
    configured: bool,
    /// Таймер загрузки `<track>` взведён (Blink `load_timer_.IsActive()`).
    load_pending: bool,
    /// Blink `HTMLTrackElement::url_` (`None` — пустой URL).
    url: Option<String>,
    /// Действующая загрузка (Blink `HTMLTrackElement::loader_`): её номер.
    loader: Option<u32>,
    /// Номер последней загрузки.
    loads: u32,
}

/// HTML `TextTrack` (Blink `TextTrack`, у `<track>` — `LoadableTextTrack`).
#[derive(Trace)]
pub struct TextTrack {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    /// Элемент `<track>` (Blink `LoadableTextTrack::track_element_`); у `addTextTrack` — нет.
    element: Member<Node>,
    /// Blink `track_list_`.
    list: Member<TextTrackList>,
    /// Blink `cues_`.
    cues: Member<TextTrackCueList>,
    /// Blink `active_cues_`.
    active_cues: Member<TextTrackCueList>,
    #[no_trace]
    state: GcCell<TrackState>,
}

impl Wrappable for TextTrack {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "TextTrack"
    }
}

fn new_track<'s>(cx: &mut Scope<'s, '_>, state: TrackState) -> Gc<'s, TextTrack> {
    Gc::new(
        cx,
        TextTrack {
            wrapper: WrapperSlot::new(),
            listeners: MemberVec::new(),
            element: Member::empty(),
            list: Member::empty(),
            cues: Member::empty(),
            active_cues: Member::empty(),
            state: GcCell::new(state),
        },
    )
}

fn mode<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, TextTrack>) -> Mode {
    t.state.with(cx, |s| s.mode)
}

/// Вид дорожки: у `<track>` — по атрибуту `kind` (Blink `ParseAttribute`: нет атрибута —
/// `subtitles`, неизвестное значение — `metadata`, без учёта регистра ASCII).
fn kind<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, TextTrack>) -> Kind {
    match t.element.get(cx) {
        Some(el) => match el.attribute(cx, "kind") {
            None => Kind::Subtitles,
            Some(v) => Kind::parse(&v.to_ascii_lowercase()).unwrap_or(Kind::Metadata),
        },
        None => t.state.with(cx, |s| s.kind),
    }
}

/// Строковое свойство дорожки: у `<track>` — атрибут `attr` (Blink держит его копию через
/// `ParseAttribute`), иначе — значение `addTextTrack`.
fn text_prop<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, TextTrack>, attr: &str, own: impl FnOnce(&TrackState) -> String) -> String {
    match t.element.get(cx) {
        Some(el) => el.attribute(cx, attr).unwrap_or_default(),
        None => t.state.with(cx, |s| own(s)),
    }
}

fn track_id<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, TextTrack>) -> String {
    text_prop(cx, t, "id", |_| String::new())
}

fn language<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, TextTrack>) -> String {
    text_prop(cx, t, "srclang", |s| s.language.clone())
}

/// Blink `TextTrack::IsDefault` (`LoadableTextTrack`: атрибут `default` у `<track>`).
fn is_default<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, TextTrack>) -> bool {
    t.element.get(cx).is_some_and(|el| el.attribute(cx, "default").is_some())
}

/// Blink `TextTrack::MediaElement`.
fn media_element<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, TextTrack>) -> Option<Gc<'s, Node>> {
    t.list.get(cx)?.owner.get(cx)
}

fn ensure_cues<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, TextTrack>) -> Gc<'s, TextTrackCueList> {
    if let Some(c) = t.cues.get(cx) {
        return c;
    }
    let c = new_cue_list(cx);
    t.cues.set(cx, Some(c));
    c
}

/// Blink `TextTrack::setMode` и `LoadableTextTrack::setMode` (загрузка `<track>`, пока
/// `readyState` — `NONE`).
fn set_mode<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, TextTrack>, m: Mode) {
    if mode(cx, t) != m {
        t.state.with(cx, |s| s.mode = m);
        if let Some(media) = media_element(cx, t) {
            mode_changed(cx, media, t);
        }
    }
    if let Some(el) = t.element.get(cx)
        && t.state.with(cx, |s| s.readiness) == NOT_LOADED
    {
        schedule_load(cx, el);
    }
}

/// Blink `HTMLMediaElement::TextTrackModeChanged`.
fn mode_changed<'s>(cx: &mut Scope<'s, '_>, media: Gc<'s, Node>, t: Gc<'s, TextTrack>) {
    if t.element.get(cx).is_some() {
        t.state.with(cx, |s| s.configured = true);
    }
    let list = text_tracks(cx, media);
    schedule_change(cx, list);
}

/// Blink `TextTrack::Reset`: cues отвязываются, списки пустеют.
fn reset<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, TextTrack>) {
    let Some(cues) = t.cues.get(cx) else { return };
    for i in 0..cues.list.len(cx) {
        if let Some(c) = cues.list.get(cx, i) {
            c.track.set(cx, None);
        }
    }
    clear(cx, &cues.list);
    if let Some(a) = t.active_cues.get(cx) {
        clear(cx, &a.list);
    }
}

fn clear<T: Trace + 'static>(cx: &mut Scope<'_, '_>, v: &MemberVec<T>) {
    while !v.is_empty(cx) {
        v.remove(cx, v.len(cx) - 1);
    }
}

impl TextTrackMethods<Dom> for TextTrack {
    fn kind<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> TextTrackKind {
        kind(cx, this).idl()
    }
    fn label<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        text_prop(cx, this, "label", |s| s.label.clone())
    }
    fn language<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        language(cx, this)
    }
    fn id<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        track_id(cx, this)
    }
    fn mode<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> TextTrackMode {
        match mode(cx, this) {
            Mode::Disabled => TextTrackMode::Disabled,
            Mode::Hidden => TextTrackMode::Hidden,
            Mode::Showing => TextTrackMode::Showing,
        }
    }
    fn set_mode<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: TextTrackMode) {
        let m = match value {
            TextTrackMode::Disabled => Mode::Disabled,
            TextTrackMode::Hidden => Mode::Hidden,
            TextTrackMode::Showing => Mode::Showing,
        };
        set_mode(cx, this, m);
    }
    /// Blink `TextTrack::cues`: при `disabled` — `null`.
    fn cues<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, TextTrackCueList>> {
        (mode(cx, this) != Mode::Disabled).then(|| ensure_cues(cx, this))
    }
    /// Blink `TextTrack::activeCues`: один объект, заполняется активными cues (без временной
    /// шкалы активных нет).
    fn active_cues<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, TextTrackCueList>> {
        if mode(cx, this) == Mode::Disabled {
            return None;
        }
        if let Some(a) = this.active_cues.get(cx) {
            return Some(a);
        }
        let a = new_cue_list(cx);
        this.active_cues.set(cx, Some(a));
        Some(a)
    }
    /// Blink `TextTrack::addCue`: cue с `NaN` во времени не добавляется; cue чужой дорожки
    /// сначала снимается с неё.
    fn add_cue<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, cue: Gc<'s, TextTrackCue>) {
        let (start, end) = cue.data.with(cx, |d| (d.start, d.end));
        if start.is_nan() || end.is_nan() {
            return;
        }
        while let Some(other) = cue.track.get(cx) {
            if remove_cue(cx, other, cue).is_err() {
                break;
            }
        }
        cue.track.set(cx, Some(this));
        let list = ensure_cues(cx, this);
        add_to_cue_list(cx, list, cue);
    }
    fn remove_cue<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, cue: Gc<'s, TextTrackCue>) -> Fallible<()> {
        remove_cue(cx, this, cue)
    }
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

/// Blink `TextTrack::removeCue`.
fn remove_cue<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, TextTrack>, cue: Gc<'s, TextTrackCue>) -> Fallible<()> {
    if !cue.track.get(cx).is_some_and(|x| Gc::ptr_eq(x, t)) {
        return Err(dom_err("NotFoundError", "The specified cue is not listed in the TextTrack's list of cues."));
    }
    if let Some(list) = t.cues.get(cx)
        && let Some(i) = position(cx, &list.list, cue)
    {
        list.list.remove(cx, i);
    }
    cue.track.set(cx, None);
    Ok(())
}

// --- TextTrackCueList ------------------------------------------------------------------------

/// HTML `TextTrackCueList`: cues по `startTime`, при равенстве — по убыванию `endTime`.
#[derive(Trace)]
pub struct TextTrackCueList {
    wrapper: WrapperSlot,
    list: MemberVec<TextTrackCue>,
}

impl Wrappable for TextTrackCueList {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "TextTrackCueList"
    }
}

fn new_cue_list<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, TextTrackCueList> {
    Gc::new(cx, TextTrackCueList { wrapper: WrapperSlot::new(), list: MemberVec::new() })
}

/// Blink `TextTrackCueList::Add`: место — `upper_bound` по `CueIsBefore`; тот же cue прямо
/// перед местом не добавляется.
fn add_to_cue_list<'s>(cx: &mut Scope<'s, '_>, list: Gc<'s, TextTrackCueList>, cue: Gc<'s, TextTrackCue>) {
    let key = cue.data.with(cx, |d| (d.start, d.end));
    let (mut lo, mut hi) = (0, list.list.len(cx));
    while lo < hi {
        let mid = (lo + hi) / 2;
        let other = list.list.get(cx, mid).map(|c| c.data.with(cx, |d| (d.start, d.end)));
        // `upper_bound`: первое `other`, перед которым `cue` (`CueIsBefore(cue, other)`).
        let before = other.is_some_and(|(s, e)| key.0 < s || (key.0 == s && key.1 > e));
        if before {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    if lo > 0 && list.list.get(cx, lo - 1).is_some_and(|c| Gc::ptr_eq(c, cue)) {
        return;
    }
    insert_at(cx, &list.list, lo, cue);
}

impl TextTrackCueListMethods<Dom> for TextTrackCueList {
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.list.len(cx) as u32
    }
    fn indexed_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, TextTrackCue>> {
        this.list.get(cx, index as usize)
    }
    fn get_cue_by_id<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, id: String) -> Option<Gc<'s, TextTrackCue>> {
        for i in 0..this.list.len(cx) {
            let c = this.list.get(cx, i)?;
            if c.data.with(cx, |d| d.id == id) {
                return Some(c);
            }
        }
        None
    }
}

// --- TextTrackCue / VTTCue -------------------------------------------------------------------

/// Поля `TextTrackCue` и `VTTCue` (Blink `VTTCue`).
#[derive(Clone)]
struct CueData {
    id: String,
    start: f64,
    end: f64,
    pause_on_exit: bool,
    settings: Settings,
    text: String,
}

/// HTML `TextTrackCue`; все cues — `VTTCue` (иных подклассов в срезе нет).
#[derive(Trace)]
pub struct TextTrackCue {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    /// Blink `track_`.
    track: Member<TextTrack>,
    /// Документ создания (Blink `VTTCue::GetDocument`): узлы `getCueAsHTML`.
    document: Member<Node>,
    #[no_trace]
    data: GcCell<CueData>,
}

impl Wrappable for TextTrackCue {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "VTTCue"
    }
}

fn new_cue<'s>(cx: &mut Scope<'s, '_>, document: Option<Gc<'s, Node>>, data: CueData) -> Gc<'s, TextTrackCue> {
    let c = Gc::new(
        cx,
        TextTrackCue {
            wrapper: WrapperSlot::new(),
            listeners: MemberVec::new(),
            track: Member::empty(),
            document: Member::empty(),
            data: GcCell::new(data),
        },
    );
    c.document.set(cx, document);
    c
}

/// Blink `IsInvalidPercentage`: вне `[0, 100]` — `IndexSizeError`.
fn percentage(value: f64) -> Fallible<f64> {
    if (0.0..=100.0).contains(&value) {
        return Ok(value);
    }
    let v = crate::forms::js_number_string(value);
    Err(dom_err("IndexSizeError", format!("The value provided ({v}) is outside the range [0, 100].")))
}

fn auto_or(v: Option<f64>) -> AutoKeywordOrDouble {
    v.map_or(AutoKeywordOrDouble::AutoKeyword(AutoKeyword::Auto), AutoKeywordOrDouble::Double)
}

/// Blink `VTTTreeBuilder::BuildFromString` и `VTTCue::CopyVTTNodeToDOMTree` за один проход:
/// фрагмент с HTML-элементами (`VTTElement::CreateEquivalentHTMLElement`).
fn cue_fragment<'s>(cx: &mut Scope<'s, '_>, doc: Option<Gc<'s, Node>>, text: &str) -> Gc<'s, Node> {
    let root = Node::new_in(cx, doc, NodeKind::Fragment);
    if text.is_empty() {
        let t = Node::new_in(cx, doc, NodeKind::Text);
        node::insert(cx, root, t, None);
        return root;
    }
    // Имена открытых меток; `parent` — узел последней, без меток — `root`.
    let mut open: Vec<String> = Vec::new();
    let mut parent = root;
    for token in vtt::tokens(text) {
        match token {
            Token::Text(s) => {
                let t = Node::new_in(cx, doc, NodeKind::Text);
                t.set_data(cx, s);
                node::insert(cx, parent, t, None);
            }
            Token::Start(name, classes, annotation) => {
                let tag = match name.as_str() {
                    "c" | "v" | "lang" => "span",
                    "b" | "i" | "u" | "ruby" => name.as_str(),
                    // `<rt>` — только прямо в `<ruby>`.
                    "rt" if open.last().is_some_and(|n| n == "ruby") => "rt",
                    _ => continue,
                };
                let name_of = crate::document::html_qual(tag);
                let el = Node::new_in(cx, doc, NodeKind::Element { name: name_of, parser_line: 0, unknown: false });
                let attr = match name.as_str() {
                    "v" => Some(("title", annotation)),
                    "lang" => Some(("lang", annotation)),
                    _ => None,
                };
                for (k, v) in attr.into_iter().chain((!classes.is_empty()).then_some(("class", classes))) {
                    let k = html5ever::QualName::new(None, html5ever::ns!(), k.into());
                    crate::element::set_attr_value(cx, el, k, v);
                }
                node::insert(cx, parent, el, None);
                open.push(name);
                parent = el;
            }
            Token::End(name) => {
                let Some(current) = open.last() else { continue };
                // `</ruby>` закрывает и `<rt>`; имя неизвестной метки открытым не бывает.
                if *current != name {
                    if !(current == "rt" && name == "ruby") {
                        continue;
                    }
                    open.pop();
                    parent = parent.parent(cx).unwrap_or(root);
                }
                open.pop();
                parent = parent.parent(cx).unwrap_or(root);
            }
            Token::Timestamp(s) => {
                if let Some(t) = vtt::time_stamp(&s) {
                    let pi = Node::new_in(cx, doc, NodeKind::Pi { target: "timestamp".into() });
                    pi.set_data(cx, vtt::serialize_time_stamp(t));
                    node::insert(cx, parent, pi, None);
                }
            }
        }
    }
    root
}

/// Blink `ExceptionMessages::NotAFiniteNumber`.
fn not_finite(v: f64, name: &str) -> Error {
    let what = if v.is_infinite() { "infinite." } else { "not a number." };
    Error::Type(format!("The {name} is {what}"))
}

/// Изменение поля cue (Blink `CueWillChange`/`CueDidChange`): если поменялось время, cue в
/// списке своей дорожки встаёт на новое место (`UpdateCueIndex`).
fn change<'s>(cx: &mut Scope<'s, '_>, cue: Gc<'s, TextTrackCue>, affects_order: bool, f: impl FnOnce(&mut CueData)) {
    cue.data.with(cx, f);
    if !affects_order {
        return;
    }
    if let Some(t) = cue.track.get(cx)
        && let Some(list) = t.cues.get(cx)
        && let Some(i) = position(cx, &list.list, cue)
    {
        list.list.remove(cx, i);
        add_to_cue_list(cx, list, cue);
    }
}

impl TextTrackCueMethods<Dom> for TextTrackCue {
    fn track<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, TextTrack>> {
        this.track.get(cx)
    }
    fn id<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.data.with(cx, |d| d.id.clone())
    }
    fn set_id<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        change(cx, this, false, |d| d.id = value);
    }
    fn start_time<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.data.with(cx, |d| d.start)
    }
    fn set_start_time<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        if this.data.with(cx, |d| d.start) != value {
            change(cx, this, true, |d| d.start = value);
        }
    }
    fn end_time<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.data.with(cx, |d| d.end)
    }
    /// Blink `setEndTime`: `NaN` и `-Infinity` — `TypeError`.
    fn set_end_time<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) -> Fallible<()> {
        if value.is_nan() || value == f64::NEG_INFINITY {
            return Err(not_finite(value, "endTime"));
        }
        if this.data.with(cx, |d| d.end) != value {
            change(cx, this, true, |d| d.end = value);
        }
        Ok(())
    }
    fn pause_on_exit<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.data.with(cx, |d| d.pause_on_exit)
    }
    fn set_pause_on_exit<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: bool) {
        change(cx, this, false, |d| d.pause_on_exit = value);
    }
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl VTTCueMethods<Dom> for TextTrackCue {
    /// Blink `VTTCue::Create`.
    fn constructor<'s>(cx: &mut Scope<'s, '_>, start_time: f64, end_time: f64, text: String) -> Fallible<Gc<'s, Self>> {
        if end_time.is_nan() || end_time == f64::NEG_INFINITY {
            return Err(not_finite(end_time, "endTime"));
        }
        let data = CueData {
            id: String::new(),
            start: start_time,
            end: end_time,
            pause_on_exit: false,
            settings: Settings::default(),
            text,
        };
        let doc = node::current_window(cx).map(|w| w.document(cx));
        Ok(new_cue(cx, doc, data))
    }
    fn vertical<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> DirectionSetting {
        match this.data.with(cx, |d| d.settings.vertical) {
            "rl" => DirectionSetting::Rl,
            "lr" => DirectionSetting::Lr,
            _ => DirectionSetting::Empty,
        }
    }
    fn set_vertical<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: DirectionSetting) {
        let v = match value {
            DirectionSetting::Rl => "rl",
            DirectionSetting::Lr => "lr",
            DirectionSetting::Empty => "",
        };
        change(cx, this, false, |d| d.settings.vertical = v);
    }
    fn snap_to_lines<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.data.with(cx, |d| d.settings.snap_to_lines)
    }
    fn set_snap_to_lines<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: bool) {
        change(cx, this, false, |d| d.settings.snap_to_lines = value);
    }
    fn line<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> AutoKeywordOrDouble {
        auto_or(this.data.with(cx, |d| d.settings.line))
    }
    fn set_line<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: AutoKeywordOrDouble) {
        let v = match value {
            AutoKeywordOrDouble::AutoKeyword(_) => None,
            AutoKeywordOrDouble::Double(v) => Some(v),
        };
        change(cx, this, false, |d| d.settings.line = v);
    }
    fn position<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> AutoKeywordOrDouble {
        auto_or(this.data.with(cx, |d| d.settings.position))
    }
    fn set_position<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: AutoKeywordOrDouble) -> Fallible<()> {
        let v = match value {
            AutoKeywordOrDouble::AutoKeyword(_) => None,
            AutoKeywordOrDouble::Double(v) => Some(percentage(v)?),
        };
        change(cx, this, false, |d| d.settings.position = v);
        Ok(())
    }
    fn size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.data.with(cx, |d| d.settings.size)
    }
    fn set_size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) -> Fallible<()> {
        let v = percentage(value)?;
        change(cx, this, false, |d| d.settings.size = v);
        Ok(())
    }
    fn align<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> AlignSetting {
        match this.data.with(cx, |d| d.settings.align) {
            "start" => AlignSetting::Start,
            "end" => AlignSetting::End,
            "left" => AlignSetting::Left,
            "right" => AlignSetting::Right,
            _ => AlignSetting::Center,
        }
    }
    fn set_align<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: AlignSetting) {
        let a = match value {
            AlignSetting::Start => "start",
            AlignSetting::Center => "center",
            AlignSetting::End => "end",
            AlignSetting::Left => "left",
            AlignSetting::Right => "right",
        };
        change(cx, this, false, |d| d.settings.align = a);
    }
    fn text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.data.with(cx, |d| d.text.clone())
    }
    fn set_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        change(cx, this, false, |d| d.text = value);
    }
    /// Blink `getCueAsHTML`: новый фрагмент на каждый вызов.
    fn get_cue_as_html<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        let (doc, text) = (this.document.get(cx), this.data.with(cx, |d| d.text.clone()));
        cue_fragment(cx, doc, &text)
    }
}

/// Blink `TextTrackCue::DispatchEventInternal`: у cue выключенной дорожки событие не
/// отправляется (`kCanceledBeforeDispatch`).
pub(crate) fn cancel_before_dispatch<'s>(cx: &mut Scope<'s, '_>, t: TrackTarget<'s>) -> bool {
    match t {
        TrackTarget::Cue(c) => c.track.get(cx).is_some_and(|tr| mode(cx, tr) == Mode::Disabled),
        _ => false,
    }
}

// --- TrackEvent ------------------------------------------------------------------------------

impl TrackEventMethods<Dom> for Event {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, type_: String, init: TrackEventInit<'s, Dom>) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::Track, type_, &init.base, false);
        e.set_related(cx, init.track.flatten().map(Into::into));
        Ok(e)
    }
    fn track<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, TextTrack>> {
        match TrackTarget::from_any(this.related(cx)?)? {
            TrackTarget::Track(t) => Some(t),
            _ => None,
        }
    }
}

// --- цели событий ----------------------------------------------------------------------------

/// Цель события из этого модуля (вариант [`Target::Track`]): родителя в пути нет.
#[derive(Clone, Copy)]
pub(crate) enum TrackTarget<'s> {
    List(Gc<'s, TextTrackList>),
    Track(Gc<'s, TextTrack>),
    Cue(Gc<'s, TextTrackCue>),
}

impl<'s> TrackTarget<'s> {
    pub(crate) fn listeners(&self) -> &Listeners {
        match self {
            TrackTarget::List(l) => &l.listeners,
            TrackTarget::Track(t) => &t.listeners,
            TrackTarget::Cue(c) => &c.listeners,
        }
    }
    pub(crate) fn from_any(a: AnyGc<'s>) -> Option<Self> {
        if let Some(l) = a.downcast::<TextTrackList>() {
            return Some(TrackTarget::List(l));
        }
        if let Some(t) = a.downcast::<TextTrack>() {
            return Some(TrackTarget::Track(t));
        }
        a.downcast::<TextTrackCue>().map(TrackTarget::Cue)
    }
    pub(crate) fn to_js_in(self, cx: &mut Scope<'s, '_>, r: JsObject<'s>) -> JsObject<'s> {
        match self {
            TrackTarget::List(l) => untra_js::to_js_in(cx, l, r),
            TrackTarget::Track(t) => untra_js::to_js_in(cx, t, r),
            TrackTarget::Cue(c) => untra_js::to_js_in(cx, c, r),
        }
    }
    pub(crate) fn same(self, other: TrackTarget<'s>) -> bool {
        match (self, other) {
            (TrackTarget::List(a), TrackTarget::List(b)) => Gc::ptr_eq(a, b),
            (TrackTarget::Track(a), TrackTarget::Track(b)) => Gc::ptr_eq(a, b),
            (TrackTarget::Cue(a), TrackTarget::Cue(b)) => Gc::ptr_eq(a, b),
            _ => false,
        }
    }
    pub(crate) fn any(self) -> AnyGc<'s> {
        match self {
            TrackTarget::List(l) => l.into(),
            TrackTarget::Track(t) => t.into(),
            TrackTarget::Cue(c) => c.into(),
        }
    }
}

/// Ссылка на цель из этого модуля в поле события.
#[derive(Trace)]
pub(crate) struct TrackRef {
    list: Member<TextTrackList>,
    track: Member<TextTrack>,
    cue: Member<TextTrackCue>,
}

impl TrackRef {
    pub(crate) fn empty() -> Self {
        TrackRef { list: Member::empty(), track: Member::empty(), cue: Member::empty() }
    }
    pub(crate) fn get<'s>(&self, cx: &Scope<'s, '_>) -> Option<TrackTarget<'s>> {
        if let Some(l) = self.list.get(cx) {
            return Some(TrackTarget::List(l));
        }
        if let Some(t) = self.track.get(cx) {
            return Some(TrackTarget::Track(t));
        }
        self.cue.get(cx).map(TrackTarget::Cue)
    }
    pub(crate) fn set(&self, cx: &mut Scope<'_, '_>, t: Option<TrackTarget<'_>>) {
        self.list.set(cx, None);
        self.track.set(cx, None);
        self.cue.set(cx, None);
        match t {
            Some(TrackTarget::List(l)) => self.list.set(cx, Some(l)),
            Some(TrackTarget::Track(t)) => self.track.set(cx, Some(t)),
            Some(TrackTarget::Cue(c)) => self.cue.set(cx, Some(c)),
            None => {}
        }
    }
}

macro_rules! event_target {
    ($ty:ty, $variant:ident) => {
        impl EventTargetMethods<Dom> for $ty {
            fn add_event_listener<'s>(
                this: Gc<'s, Self>,
                cx: &mut Scope<'s, '_>,
                type_: String,
                listener: Option<JsObject<'s>>,
                options: Option<AddEventListenerOptionsOrBoolean<'s>>,
            ) {
                events::add_event_listener(cx, Target::Track(TrackTarget::$variant(this)), type_, listener, options);
            }
            fn remove_event_listener<'s>(
                this: Gc<'s, Self>,
                cx: &mut Scope<'s, '_>,
                type_: String,
                listener: Option<JsObject<'s>>,
                options: Option<BooleanOrEventListenerOptions>,
            ) {
                events::remove_event_listener(cx, Target::Track(TrackTarget::$variant(this)), &type_, listener, options);
            }
            fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) -> Fallible<bool> {
                events::dispatch_event(cx, Target::Track(TrackTarget::$variant(this)), event)
            }
        }
    };
}

event_target!(TextTrackList, List);
event_target!(TextTrack, Track);
event_target!(TextTrackCue, Cue);

// --- HTMLMediaElement ------------------------------------------------------------------------

/// Blink `HTMLMediaElement::addTextTrack`: дорожка `LOADED`, в список, затем `hidden`.
pub(crate) fn add_text_track<'s>(
    cx: &mut Scope<'s, '_>,
    media: Gc<'s, Node>,
    kind: TextTrackKind,
    label: String,
    language: String,
) -> Gc<'s, TextTrack> {
    let state = TrackState { kind: Kind::from_idl(kind), label, language, readiness: LOADED, ..TrackState::default() };
    let t = new_track(cx, state);
    let list = text_tracks(cx, media);
    append(cx, list, t);
    set_mode(cx, t, Mode::Hidden);
    t
}

/// Медиа-элемент создан разборщиком: дети ещё разбираются.
pub(crate) fn parser_created<'s>(cx: &mut Scope<'s, '_>, media: Gc<'s, Node>) {
    let list = text_tracks(cx, media);
    list.state.with(cx, |s| s.parsing = true);
}

/// Blink `HTMLMediaElement::FinishParsingChildren`: снят со стека открытых — выбор дорожек.
pub(crate) fn finish_parsing<'s>(cx: &mut Scope<'s, '_>, media: Gc<'s, Node>) {
    if let Some(list) = list_of(cx, media) {
        list.state.with(cx, |s| s.parsing = false);
    }
    honor_user_preferences(cx, media);
}

/// Blink `ScheduleAutomaticTextTrackSelection`: одна задача на несколько добавлений.
fn schedule_selection<'s>(cx: &mut Scope<'s, '_>, media: Gc<'s, Node>) {
    let list = text_tracks(cx, media);
    if list.state.with(cx, |s| std::mem::replace(&mut s.selection_task, true)) {
        return;
    }
    let media = Root::new(media);
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let media = media.get(cx);
        if let Some(list) = list_of(cx, media) {
            list.state.with(cx, |s| s.selection_task = false);
        }
        honor_user_preferences(cx, media);
        Ok(())
    });
}

/// Язык пользователя (Blink `UserPreferredLanguages`: язык платформы) — первый язык профиля.
fn platform_language<'s>(cx: &mut Scope<'s, '_>, media: Gc<'s, Node>) -> Option<String> {
    let doc = Node::owner_document(media, cx)?;
    let w = node::execution_window(cx, doc)?;
    w.profile().map(|p| untra_profile::derive::navigator_language(p).replace('_', "-"))
}

/// Blink `TextTrackSelectionScore`: у `subtitles`/`captions` — совпадение языка с языком
/// пользователя (`IndexOfBestMatchingLanguageInList`: точное или по первым двум символам).
fn selection_score<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, TextTrack>, user: Option<&str>) -> bool {
    if !matches!(kind(cx, t), Kind::Subtitles | Kind::Captions) {
        return false;
    }
    let lang = language(cx, t);
    let Some(user) = user.filter(|_| !lang.is_empty()) else { return false };
    let (l, u) = (lang.as_bytes(), user.as_bytes());
    let language_only = l.len() == 2 || (l.len() >= 3 && l[2] == b'-');
    lang == user || (language_only && u.len() >= 2 && l[..2] == u[..2])
}

/// Blink `HonorUserPreferencesForAutomaticTextTrackSelection` и
/// `AutomaticTrackSelection::Perform` (конфигурация по умолчанию).
fn honor_user_preferences<'s>(cx: &mut Scope<'s, '_>, media: Gc<'s, Node>) {
    let Some(list) = list_of(cx, media) else { return };
    let n = list.len(cx);
    if n == 0 {
        return;
    }
    // Группы: субтитры и подписи, описания, главы, метаданные; у каждой — места дорожек в списке
    // и «есть видимая». Скриптов до конца выбора нет (`set_mode` только ставит задачи): места верны.
    let mut groups: [(Vec<usize>, bool); 4] = Default::default();
    for i in 0..n {
        let Some(t) = list.nth(cx, i) else { continue };
        let g = match kind(cx, t) {
            Kind::Subtitles | Kind::Captions => 0,
            Kind::Descriptions => 1,
            Kind::Chapters => 2,
            Kind::Metadata => 3,
        };
        if mode(cx, t) == Mode::Showing {
            groups[g].1 = true;
        }
        if t.state.with(cx, |s| s.configured) {
            continue;
        }
        groups[g].0.push(i);
    }
    let user = platform_language(cx, media);
    let [captions, descriptions, chapters, metadata] = groups;
    for (tracks, visible) in [captions, descriptions, chapters] {
        // Blink `PerformAutomaticTextTrackSelection` при предпочтении `kDefault`: включается
        // дорожка `default` (у дорожки без языкового совпадения — если в группе нет видимой).
        let mut chosen = None;
        for i in tracks {
            let Some(t) = list.nth(cx, i) else { continue };
            if chosen.is_none() && is_default(cx, t) && (selection_score(cx, t, user.as_deref()) || !visible) {
                chosen = Some(t);
            }
        }
        if let Some(t) = chosen {
            set_mode(cx, t, Mode::Showing);
        }
    }
    // Blink `EnableDefaultMetadataTextTracks`.
    for i in metadata.0 {
        let Some(t) = list.nth(cx, i) else { continue };
        if mode(cx, t) == Mode::Disabled && is_default(cx, t) {
            set_mode(cx, t, Mode::Hidden);
        }
    }
}

// --- HTMLTrackElement ------------------------------------------------------------------------

/// Blink `HTMLTrackElement::EnsureTrack`.
fn ensure_track<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, TextTrack> {
    let rare = el.ensure_rare(cx);
    if let Some(t) = rare.track.get(cx) {
        return t;
    }
    let t = new_track(cx, TrackState::default());
    t.element.set(cx, Some(el));
    rare.track.set(cx, Some(t));
    SEEN.set(true);
    t
}

/// Blink `HTMLTrackElement::MediaElement`: родитель — медиа-элемент.
fn media_parent<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    el.parent(cx).filter(|p| crate::media::is_media(p))
}

/// Blink `HTMLTrackElement::ScheduleLoad`: загрузка — задачей сетевого источника, только у
/// дорожки `hidden`/`showing` с медиа-родителем.
fn schedule_load<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let t = ensure_track(cx, el);
    if t.state.with(cx, |s| s.load_pending) || mode(cx, t) == Mode::Disabled || media_parent(cx, el).is_none() {
        return;
    }
    t.state.with(cx, |s| s.load_pending = true);
    let el = Root::new(el);
    post_task(cx, TaskSource::Networking, move |cx| {
        let el = el.get(cx);
        let t = ensure_track(cx, el);
        t.state.with(cx, |s| s.load_pending = false);
        load_timer_fired(cx, el, t);
        Ok(())
    });
}

/// Blink `HTMLTrackElement::LoadTimerFired`.
fn load_timer_fired<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, t: Gc<'s, TextTrack>) {
    // Blink `GetNonEmptyURLAttribute`: пустой атрибут — пустой URL; неразобранный остаётся как есть.
    let src = el.attribute(cx, "src").map(|s| s.trim_matches(|c: char| c.is_ascii_whitespace()).to_owned());
    let parsed = src.filter(|s| !s.is_empty()).map(|s| node::encoding_parse_url(cx, el, &s).map_err(|_| s));
    let url = parsed.as_ref().map(|u| u.as_ref().map_or_else(Clone::clone, |u| u.as_str().to_owned()));
    if t.state.with(cx, |s| s.url == url && s.readiness != NOT_LOADED) {
        return;
    }
    reset(cx, t);
    t.state.with(cx, |s| {
        s.url = url;
        s.readiness = LOADING;
    });
    // Blink `CanLoadUrl`: медиа-родитель, непустой URL и CSP `media-src`.
    let window = subresources::active_window(cx, el).map(|(_, w)| w);
    let (Some(media), Some(url), Some(w)) = (media_parent(cx, el), parsed, window) else {
        return did_complete_load(cx, el, t, false);
    };
    let url = url.ok().and_then(|u| crate::address::to_boundary(&u));
    if let Some(url) = &url {
        let check = crate::csp::Check::url(crate::csp::Directive::MediaSrc, url);
        if !crate::csp::allow_request(cx, w, &check, false) {
            return did_complete_load(cx, el, t, false);
        }
    }
    // Прежняя загрузка не завершена: сначала её отказ (`error`), затем новая.
    if t.state.with(cx, |s| s.loader.is_some()) {
        did_complete_load(cx, el, t, false);
    }
    let generation = t.state.with(cx, |s| {
        s.loads = s.loads.wrapping_add(1);
        s.loader = Some(s.loads);
        s.loads
    });
    let load = TrackLoad { el: Root::new(el), generation };
    let cross_origin = subresources::cross_origin(media.attribute(cx, "crossorigin").as_deref());
    match (url, subresources::host()) {
        (Some(url), _) if url.scheme() == "data" => {
            let body = subresources::data_url(&url).map(|(_, body)| body);
            track_done(cx, load, body);
        }
        (Some(url), _) if url.scheme() == "blob" && url.origin().ascii_serialization() == w.origin_text(cx) => {
            let body = blob_body(cx, w, url);
            track_done(cx, load, body);
        }
        // Blink `BaseFetchContext::CanRequestInternal`: режим `same-origin` к чужому адресу —
        // отказ до запроса (без записи Resource Timing) с сообщением консоли.
        (Some(url), _) if url.scheme() != "blob" && cross_origin.is_none() && !same_origin(cx, w, &url) => {
            print_access_denied(cx, w, url.as_str());
            track_done(cx, load, None);
        }
        (Some(url), Some(host)) => {
            // Чужой `blob:` (`SecurityOrigin::CanDisplay`): сообщение, затем отказ сети.
            if url.scheme() == "blob" {
                crate::top_navigation::console_error_with(crate::ConsoleSource::Javascript, |shown| {
                    format!("Not allowed to load local resource: {}", shown(url.as_str()))
                });
            }
            let fetch =
                Fetch { url, cross_origin, referrer_policy: None, referrer: None, initiator: "track", render_blocking: false, untimed: false };
            host.track(cx, w, fetch, load);
        }
        _ => track_done(cx, load, None),
    }
}

/// Тело `blob:` из хранилища происхождения окна `w` (без сети); `None` — записи нет.
fn blob_body<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, url: url::Url) -> Option<Vec<u8>> {
    let request = NetRequest {
        url,
        method: "GET".into(),
        headers: Vec::new(),
        body: None,
        mode: RequestMode::SameOrigin,
        credentials: RequestCredentials::SameOrigin,
        redirect: RequestRedirect::Follow,
        referrer: Referrer::Client,
        referrer_policy: untra_bindings::ReferrerPolicy::Empty,
        source: RequestSource::Fetch,
        use_cors_preflight: false,
        cache: untra_bindings::RequestCache::Default,
        exempt_headers: Vec::new(),
    };
    let wrapper = untra_js::to_js(cx, w);
    untra_js::with_context_of(cx, wrapper, |cx| untra_web::fetch_sync(cx, request, None))?.ok().map(|r| r.body)
}

/// Blink `cors::CalculateCorsFlag` для режима `same-origin`: адрес того же происхождения, что
/// документ окна (непрозрачные происхождения не равны ничему).
fn same_origin<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, url: &url::Url) -> bool {
    let origin = url.origin();
    origin.is_tuple() && origin.ascii_serialization() == w.origin_text(cx)
}

/// Blink `BaseFetchContext::PrintAccessDeniedMessage`.
fn print_access_denied<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, url: &str) {
    let frame = w.url(cx);
    let file = url.starts_with("file:") || frame.scheme() == "file";
    let tail = if file { ". 'file:' URLs are treated as unique security origins.\n" } else { ". Domains, protocols and ports must match.\n" };
    crate::top_navigation::console_error_with(crate::ConsoleSource::Security, |shown| {
        let (url, frame) = (crate::top_navigation::elided(&shown(url)), crate::top_navigation::elided(&shown(frame.as_str())));
        format!("Unsafe attempt to load URL {url} from frame with URL {frame}{tail}")
    });
}

/// Сеть отказала в переходе по редиректу к чужому происхождению в режиме `same-origin` (Blink
/// проверяет `CanRequest` и на редиректе): сообщение консоли, затем ошибка загрузки.
pub fn track_denied(cx: &mut Scope<'_, '_>, load: TrackLoad, url: &str) {
    let el = load.el.get(cx);
    if let Some((_, w)) = subresources::active_window(cx, el) {
        print_access_denied(cx, w, url);
    }
    track_done(cx, load, None);
}

/// Ручка загрузки файла `<track>`: исход — [`track_done`] (на потоке страницы).
pub struct TrackLoad {
    el: Root<Node>,
    generation: u32,
}

/// Файл `<track>` загружен (`None` — ошибка сети): разбор, затем задачей `Networking` (Blink
/// `TextTrackLoader::cue_load_timer_`) — cues в дорожку и `load` или `error`. Исход снятой
/// загрузки отбрасывается.
pub fn track_done(cx: &mut Scope<'_, '_>, load: TrackLoad, body: Option<Vec<u8>>) {
    let cues = body.and_then(|b| vtt::parse(&b));
    post_task(cx, TaskSource::Networking, move |cx| {
        let el = load.el.get(cx);
        let t = ensure_track(cx, el);
        if t.state.with(cx, |s| s.loader) != Some(load.generation) {
            return Ok(());
        }
        let ok = cues.is_some();
        add_list_of_cues(cx, el, t, cues.unwrap_or_default());
        did_complete_load(cx, el, t, ok);
        Ok(())
    });
}

/// Blink `TextTrack::AddListOfCues`.
fn add_list_of_cues<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, t: Gc<'s, TextTrack>, cues: Vec<vtt::ParsedCue>) {
    if cues.is_empty() {
        return;
    }
    let doc = node::doc_of(cx, el);
    let list = ensure_cues(cx, t);
    for c in cues {
        let data = CueData { id: c.id, start: c.start, end: c.end, pause_on_exit: false, settings: c.settings, text: c.text };
        let cue = new_cue(cx, doc, data);
        cue.track.set(cx, Some(t));
        add_to_cue_list(cx, list, cue);
    }
}

/// Blink `HTMLTrackElement::DidCompleteLoad`: загрузчик отцеплен, событие — синхронно в задаче.
fn did_complete_load<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, t: Gc<'s, TextTrack>, ok: bool) {
    t.state.with(cx, |s| {
        s.loader = None;
        s.readiness = if ok { LOADED } else { FAILED };
    });
    events::fire(cx, Target::Node(el), if ok { "load" } else { "error" }, false);
}

/// Узел вставлен (Blink `HTMLTrackElement::InsertedInto`: `ScheduleLoad`, затем при
/// вставке прямо в медиа-элемент — `DidAddTrackElement`).
pub(crate) fn inserted<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, child: Gc<'s, Node>) {
    if child.is_html_element("track") {
        if SEEN.get() {
            schedule_load(cx, child);
        }
        if crate::media::is_media(&parent) {
            did_add_track_element(cx, parent, child);
        }
        return;
    }
    if !SEEN.get() {
        return;
    }
    // `<track>` глубже в поддереве: только `ScheduleLoad` (у дорожки без объекта он не
    // действует — она `disabled`).
    let mut n = node::next_in_tree(cx, child, child);
    while let Some(d) = n {
        if d.is_html_element("track") && d.rare(cx).is_some_and(|r| r.track.get(cx).is_some()) {
            schedule_load(cx, d);
        }
        n = node::next_in_tree(cx, d, child);
    }
}

/// Blink `HTMLMediaElement::DidAddTrackElement`.
fn did_add_track_element<'s>(cx: &mut Scope<'s, '_>, media: Gc<'s, Node>, el: Gc<'s, Node>) {
    let t = ensure_track(cx, el);
    let list = text_tracks(cx, media);
    append(cx, list, t);
    if !list.state.with(cx, |s| s.parsing) {
        schedule_selection(cx, media);
    }
}

/// Узел снят с `parent` (Blink `HTMLTrackElement::RemovedFrom` →
/// `HTMLMediaElement::DidRemoveTrackElement`).
pub(crate) fn removed<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, child: Gc<'s, Node>) {
    if !child.is_html_element("track") || !crate::media::is_media(&parent) {
        return;
    }
    let t = ensure_track(cx, child);
    t.state.with(cx, |s| s.configured = false);
    if let Some(list) = list_of(cx, parent) {
        remove(cx, list, t);
    }
}

/// Атрибут `<track>` изменён (Blink `ParseAttribute`: `src` — `ScheduleLoad`).
pub(crate) fn attr_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &html5ever::QualName) {
    if el.is_html_element("track") && name.ns == html5ever::ns!() && &*name.local == "src" {
        schedule_load(cx, el);
    }
}

impl HTMLTrackElementMethods<Dom> for Node {
    /// Blink `getReadyState`: без дорожки — `NONE`.
    fn ready_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u16 {
        this.rare(cx).and_then(|r| r.track.get(cx)).map_or(NOT_LOADED, |t| t.state.with(cx, |s| s.readiness))
    }
    fn track<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, TextTrack> {
        ensure_track(cx, this)
    }
}
