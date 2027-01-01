//! Extensions for HTTP messages in wreq_proto.

mod h1_reason_phrase;
mod informational;
mod preserve_header;
// UNTRA: строки заголовков ответа, которых нет в `HeaderMap` (ADR 017).
mod untra_header_lines;
// UNTRA: вид обрыва тела ответа (ADR 017).
mod untra_body_failure;

pub use self::{
    h1_reason_phrase::ReasonPhrase,
    informational::on_informational,
    preserve_header::{on_preserve_header, OnPreserveHeaderCallback},
    untra_body_failure::BodyFailure,
    untra_header_lines::ResponseHeaderLines,
};
pub(crate) use self::untra_body_failure::BodyCut;
pub(crate) use self::{informational::OnInformational, preserve_header::OnPreserveHeader};
