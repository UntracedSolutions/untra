//! `document.featurePolicy` и `iframe.featurePolicy` (Blink `DOMFeaturePolicy`, `IFramePolicy`;
//! интерфейс `PermissionsPolicy`, псевдоним `FeaturePolicy`): по объекту на документ или элемент.
//! Политика документа — его окна; политика кадра — та, что получил бы документ происхождения
//! его `src` с текущей контейнерной политикой (пересчёт при каждом вызове: Blink пересчитывает
//! её при смене атрибутов, `UpdateContainerPolicy`).

use crate::Dom;
use crate::node::{self, Node};
use crate::permissions_policy::{self as pp, Bound, PolicyOrigin};
use crate::window::Window;
use untra_bindings::PermissionsPolicyMethods;
use untra_js::{Gc, Member, Scope, Trace, Wrappable, WrapperSlot};
use untra_url::Url;

#[derive(Trace)]
pub struct FeaturePolicy {
    wrapper: WrapperSlot,
    /// Документ (`document.featurePolicy`) или элемент `iframe`.
    owner: Member<Node>,
}

impl FeaturePolicy {
    /// Объект `featurePolicy` документа или `iframe` (`[SameObject]` по Blink: один на владельца).
    pub(crate) fn get<'s>(cx: &mut Scope<'s, '_>, owner: Gc<'s, Node>) -> Gc<'s, FeaturePolicy> {
        let rare = owner.ensure_rare(cx);
        if let Some(p) = rare.feature_policy.get(cx) {
            return p;
        }
        let p = Gc::new(cx, FeaturePolicy { wrapper: WrapperSlot::new(), owner: Member::empty() });
        p.owner.set(cx, Some(owner));
        rare.feature_policy.set(cx, Some(p));
        p
    }

    /// Окно контекста исполнения документа `doc` (Blink `Document::GetExecutionContext`): окно
    /// документа, иначе текущее.
    fn context<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Window>> {
        doc.window.get(cx).or_else(|| node::current_window(cx))
    }

    /// Политика (`GetPolicy`) и окно её контекста.
    fn policy<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<(Bound, Gc<'s, Window>)> {
        let owner = this.owner.get(cx)?;
        if owner.is_document() {
            let w = Self::context(cx, owner)?;
            return Some((pp::window_policy(cx, &w), w));
        }
        let doc = Node::owner_document(owner, cx)?;
        let w = Self::context(cx, doc)?;
        Some((pp::iframe_policy(cx, w, owner), w))
    }
}

impl Wrappable for FeaturePolicy {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "PermissionsPolicy"
    }
}

impl PermissionsPolicyMethods<Dom> for FeaturePolicy {
    /// Blink `allowsFeature`: недоступное имя или неверное (непрозрачное) происхождение —
    /// `false` (предупреждения консоли — долг SPEC).
    fn allows_feature<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, feature: String, origin: Option<String>) -> bool {
        let Some((policy, w)) = Self::policy(this, cx) else { return false };
        let target = match origin {
            Some(o) => {
                let o = PolicyOrigin::Url(Url::parse(&o));
                if o.opaque() {
                    return false;
                }
                Some(o)
            }
            None => None,
        };
        let Some(f) = pp::names_of(&w).lookup_available(&feature) else { return false };
        match target {
            Some(o) => policy.enabled_for(f, &o),
            None => policy.enabled(f),
        }
    }

    /// Blink `GetAvailableFeatures`.
    fn features<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        let Some((_, w)) = Self::policy(this, cx) else { return Vec::new() };
        pp::names_of(&w).available().map(|f| pp::feature_name(f).to_string()).collect()
    }

    fn allowed_features<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        let Some((policy, w)) = Self::policy(this, cx) else { return Vec::new() };
        pp::names_of(&w).available().filter(|&f| policy.enabled(f)).map(|f| pp::feature_name(f).to_string()).collect()
    }

    fn get_allowlist_for_feature<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, feature: String) -> Vec<String> {
        let Some((policy, w)) = Self::policy(this, cx) else { return Vec::new() };
        match pp::names_of(&w).lookup_available(&feature) {
            Some(f) => policy.allowlist(f),
            None => Vec::new(),
        }
    }
}
