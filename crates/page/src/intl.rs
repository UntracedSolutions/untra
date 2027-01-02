//! Язык и часовой пояс ICU из профиля — то, что видят `Date` и `Intl` окна, его `iframe` и воркеров.
//!
//! Chromium: пояс ICU процесса рендерера — пояс ОС (`TimeZoneController`,
//! `third_party/blink/renderer/core/timezone/timezone_controller.cc:97-101,216-240`: `icu::TimeZone::adoptDefault`
//! и `Isolate::DateTimeConfigurationChangeNotification` всем изолятам, окна и воркеров); язык ICU — язык интерфейса
//! (`ui/base/l10n/l10n_util.cc:244-255` `GetApplicationLocale` → `base::i18n::SetDefaultIcuLocale`). Язык ICU
//! общий на процесс, как у рендерера Chrome: его видят изоляты, созданные после вызова. Пояс — свой у страницы
//! с её кадрами и воркерами ([`time_zone`]).

use untra_profile::Profile;

/// Ставит язык и пояс ICU процесса из профиля — до создания изолята страницы (кэш пояса и язык по умолчанию изолят
/// берёт при первом обращении; воркеры создают свои изоляты позже и видят то же). Язык — `locale.ui` (язык
/// интерфейса Chrome, ADR 117; `navigator.language` — `languages[0]`, от него не зависит), пояс — `locale.timezone`; календарь и система счисления ICU
/// выводит из языка, как у Chrome (расширения `-u-ca-`/`-u-nu-` изменили бы `resolvedOptions().locale`). Без
/// профиля — без изменений (режим без отпечатка). Ошибка — пустой список языков, пустой `locale.ui` или пояс, которого ICU не знает:
/// страница не создаётся, тихого отката к хосту нет.
pub(crate) fn apply(profile: Option<&Profile>) -> Result<(), String> {
    let Some(p) = profile else { return Ok(()) };
    if p.locale.languages.is_empty() {
        return Err(format!("profile {}: locale.languages is empty", p.meta.id));
    }
    untra_js::set_intl_defaults(&p.locale.ui, &p.locale.timezone).map_err(|e| format!("profile {}: {e}", p.meta.id))
}

/// Часовой пояс страницы и её воркеров: пояс профиля (без профиля — общий пояс процесса) и переопределение
/// `setTimezoneOverride`, пережившее навигацию. Профиль другой страницы процесса его не меняет.
pub(crate) fn time_zone(profile: Option<&Profile>, emulation: Option<&crate::Emulation>) -> Result<untra_js::TimeZoneGroup, String> {
    untra_js::TimeZoneGroup::new(
        profile.map(|p| p.locale.timezone.as_str()),
        emulation.and_then(|e| e.timezone.as_deref()),
    )
}
