//! Собственные размеры изображений `url()` из `content` псевдоэлементов (Blink
//! `LayoutImageResourceStyleImage::GetNaturalDimensions`): `data:` разбирается без запроса, прочие
//! адреса — по исходу загрузки окна ([`crate::style::update_style_resources`]).

use crate::image_size::{natural, sniff_data};
use crate::node::{self, Node};
use crate::subresources::{self, Entry, Subresource};
use untra_js::{Gc, Scope};
use untra_layout::NaturalSize;

/// Ключ загрузки изображения `url` элемента `host`; `None` — запроса нет (`data:`).
pub(crate) fn key_of_url<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, url: &str) -> Option<String> {
    let parsed = node::encoding_parse_url(cx, host, url).ok()?;
    let url = crate::address::to_boundary(&parsed).filter(|u| u.scheme() != "data")?;
    Some(subresources::key(Subresource::Image, None, &url))
}

/// Размер изображения `url` (текст `url()`), разрешённого относительно элемента `host`; `None` —
/// недоступен (грузится, ошибка, формат без размера в заголовке).
pub(crate) fn natural_of_url<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, url: &str) -> Option<NaturalSize> {
    let parsed = node::encoding_parse_url(cx, host, url).ok()?;
    let url = crate::address::to_boundary(&parsed)?;
    let size = if url.scheme() == "data" {
        let (mime, body) = subresources::data_url(&url)?;
        sniff_data(&mime, &body).ok().flatten()?
    } else {
        let (_, w) = subresources::active_window(cx, host)?;
        let key = subresources::key(Subresource::Image, None, &url);
        match w.with_subresources(|m| m.get(&key).copied())? {
            Entry::Image(Some(size)) => size,
            _ => return None,
        }
    };
    Some(natural(size, 1.0))
}
