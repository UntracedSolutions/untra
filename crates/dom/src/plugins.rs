//! `navigator.plugins` и `navigator.mimeTypes` (HTML §8.9.1.5): коллекции
//! (WebIDL §3.9) `PluginArray`, `MimeTypeArray`, `Plugin` из `navigator.plugins`
//! и `navigator.mime_types` профиля.
//!
//! Тождество объектов — как в Chrome 157, а не как в HTML (там объекты типов одни на окно).
//! Поведение сверено с Blink `modules/plugins/` (`dom_plugin_array.cc`, `dom_plugin.cc`,
//! `dom_mime_type.cc`, `dom_mime_type_array.cc` — LGPL, код не переносится, ADR 010 п. 3;
//! `navigator_plugins.cc`, `core/page/plugin_data.cc`):
//! - `PluginArray` и `MimeTypeArray` — по одному на `Navigator`, плагины — одни и те же объекты;
//! - у каждого плагина свой список типов (`PluginInfo`), `plugin.item(i)`/`namedItem(t)` всякий
//!   раз дают новый `MimeType` (`navigator.plugins[0][0] !== navigator.plugins[0][0]`);
//! - `navigator.mimeTypes` — типы первого плагина, взятые один раз (`GetFixedMimeTypeArray`),
//!   поэтому `navigator.mimeTypes[0] !== navigator.plugins[0][0]`;
//! - `enabledPlugin` — `navigator.plugins.namedItem(имя плагина этого типа)`: у
//!   `navigator.plugins[3][0]` это `navigator.plugins[3]`.

use crate::{Dom, Window};
use untra_bindings::{MimeTypeArrayMethods, MimeTypeMethods, PluginArrayMethods, PluginMethods};
use untra_js::{Gc, Member, MemberVec, Scope, Trace, Wrappable, WrapperSlot};
use untra_profile::types as profile;

/// `PluginArray`.
#[derive(Trace)]
pub struct PluginArray {
    wrapper: WrapperSlot,
    plugins: MemberVec<Plugin>,
}

/// `MimeTypeArray`: типы первого плагина, созданные один раз.
#[derive(Trace)]
pub struct MimeTypeArray {
    wrapper: WrapperSlot,
    types: MemberVec<MimeType>,
}

/// `Plugin`: свои строки и свой список типов (Blink `PluginInfo`).
#[derive(Trace)]
pub struct Plugin {
    wrapper: WrapperSlot,
    #[no_trace]
    data: profile::Plugin,
    #[no_trace]
    types: Vec<profile::MimeType>,
    /// `PluginArray` того же `Navigator`: через него типы находят `enabledPlugin`.
    plugins: Member<PluginArray>,
}

/// `MimeType` (Blink `DOMMimeType` над `MimeClassInfo`): свои строки и имя своего плагина.
#[derive(Trace)]
pub struct MimeType {
    wrapper: WrapperSlot,
    #[no_trace]
    data: profile::MimeType,
    #[no_trace]
    plugin: String,
    plugins: Member<PluginArray>,
}

macro_rules! wrappable {
    ($t:ty, $name:literal) => {
        impl Wrappable for $t {
            fn wrapper_slot(&self) -> &WrapperSlot {
                &self.wrapper
            }
            fn interface_name(&self) -> &'static str {
                $name
            }
        }
    };
}

wrappable!(PluginArray, "PluginArray");
wrappable!(MimeTypeArray, "MimeTypeArray");
wrappable!(Plugin, "Plugin");
wrappable!(MimeType, "MimeType");

/// Плагины и типы `Navigator` из профиля. Каждый плагин несёт все типы профиля (в Chrome у
/// каждого из пяти PDF-плагинов те же `application/pdf` и `text/pdf`); без плагинов нет и
/// типов (`GetFixedMimeTypeArray` при пустом списке пуст).
pub(crate) fn create<'s>(
    cx: &mut Scope<'s, '_>,
    plugins: &[profile::Plugin],
    types: &[profile::MimeType],
) -> (Gc<'s, PluginArray>, Gc<'s, MimeTypeArray>) {
    let pa = Gc::new(
        cx,
        PluginArray {
            wrapper: WrapperSlot::new(),
            plugins: MemberVec::new(),
        },
    );
    for p in plugins {
        let pl = Gc::new(
            cx,
            Plugin {
                wrapper: WrapperSlot::new(),
                data: p.clone(),
                types: types.to_vec(),
                plugins: Member::empty(),
            },
        );
        pl.plugins.set(cx, Some(pa));
        pa.plugins.push(cx, pl);
    }
    let ma = Gc::new(
        cx,
        MimeTypeArray {
            wrapper: WrapperSlot::new(),
            types: MemberVec::new(),
        },
    );
    if let Some(first) = pa.plugins.get(cx, 0) {
        for i in 0..first.types.len() {
            if let Some(mt) = first.mime_type(cx, i) {
                ma.types.push(cx, mt);
            }
        }
    }
    (pa, ma)
}

fn len(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl PluginArray {
    fn find<'s>(&self, cx: &Scope<'s, '_>, name: &str) -> Option<Gc<'s, Plugin>> {
        (0..self.plugins.len(cx))
            .filter_map(|i| self.plugins.get(cx, i))
            .find(|p| p.data.name == name)
    }
}

impl Plugin {
    /// Новый `MimeType` для `index`-го типа плагина (Blink `DOMPlugin::item`).
    fn mime_type<'s>(&self, cx: &mut Scope<'s, '_>, index: usize) -> Option<Gc<'s, MimeType>> {
        let data = self.types.get(index)?.clone();
        let mt = Gc::new(
            cx,
            MimeType {
                wrapper: WrapperSlot::new(),
                data,
                plugin: self.data.name.clone(),
                plugins: Member::empty(),
            },
        );
        mt.plugins.set(cx, self.plugins.get(cx));
        Some(mt)
    }
}

impl PluginArrayMethods<Dom> for PluginArray {
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        len(this.plugins.len(cx))
    }
    fn item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, Plugin>> {
        this.plugins.get(cx, index as usize)
    }
    fn named_item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<Gc<'s, Plugin>> {
        this.find(cx, &name)
    }
    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        (0..this.plugins.len(cx))
            .filter_map(|i| this.plugins.get(cx, i))
            .map(|p| p.data.name.clone())
            .collect()
    }
    /// Blink `DOMPluginArray::refresh`: сброс данных плагинов кадра (список фиксирован, объекты
    /// не меняются), при `reload` — перезагрузка кадра окна, к которому принадлежит массив.
    fn refresh<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, reload: bool) {
        if !reload {
            return;
        }
        let obj = untra_js::to_js(cx, this);
        let Some(w) = untra_js::creation_global(cx, obj).and_then(|g| g.downcast::<Window>()) else { return };
        if w.is_closed(cx) {
            return;
        }
        crate::location::reload(cx, w);
    }
}

impl MimeTypeArrayMethods<Dom> for MimeTypeArray {
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        len(this.types.len(cx))
    }
    fn item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, MimeType>> {
        this.types.get(cx, index as usize)
    }
    fn named_item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<Gc<'s, MimeType>> {
        (0..this.types.len(cx)).filter_map(|i| this.types.get(cx, i)).find(|t| t.data.kind == name)
    }
    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        (0..this.types.len(cx)).filter_map(|i| this.types.get(cx, i)).map(|t| t.data.kind.clone()).collect()
    }
}

impl PluginMethods<Dom> for Plugin {
    fn name<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.data.name.clone()
    }
    fn filename<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.data.filename.clone()
    }
    fn description<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.data.description.clone()
    }
    fn length<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u32 {
        len(this.types.len())
    }
    fn item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, MimeType>> {
        this.mime_type(cx, index as usize)
    }
    /// Первый тип с этим значением `type` — новым объектом, как `item`.
    fn named_item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<Gc<'s, MimeType>> {
        let i = this.types.iter().position(|t| t.kind == name)?;
        this.mime_type(cx, i)
    }
    fn supported_names<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Vec<String> {
        this.types.iter().map(|t| t.kind.clone()).collect()
    }
}

impl MimeTypeMethods<Dom> for MimeType {
    fn type_<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.data.kind.clone()
    }
    fn suffixes<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.data.suffixes.clone()
    }
    fn description<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.data.description.clone()
    }
    /// `navigator.plugins.namedItem(имя своего плагина)`; у окна без кадра (закрытого) — `null`
    /// (Blink `DOMMimeType::enabledPlugin`: нет `DomWindow`).
    fn enabled_plugin<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Plugin>> {
        let obj = untra_js::to_js(cx, this);
        let w = untra_js::creation_global(cx, obj).and_then(|g| g.downcast::<Window>())?;
        if w.is_closed(cx) {
            return None;
        }
        // Тип создаёт только его плагин, который есть в этом же `PluginArray`.
        let plugins = this.plugins.get(cx).expect("PluginArray задан при создании типа");
        Some(plugins.find(cx, &this.plugin).expect("плагин типа есть в своём PluginArray"))
    }
}
