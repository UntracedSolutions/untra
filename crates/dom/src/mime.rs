//! Реестр типов MIME Chrome 157, нужный DOM без загрузки: Blink `MIMETypeRegistry`
//! (`blink::IsSupportedImageMimeType`, `IsSupportedNonImageMimeType`) и известные типы по
//! расширению (`net::GetWellKnownMimeTypeFromExtension`: `kPrimaryMappings`, затем
//! `kSecondaryMappings`, без платформы).

/// `kSupportedImageTypes` (JPEG XL — декодер включён, как `Accept` изображений Chrome 157).
const IMAGE_TYPES: [&str; 14] = [
    "image/jpeg", "image/pjpeg", "image/jpg", "image/jxl", "image/webp", "image/png", "image/apng", "image/gif",
    "image/bmp", "image/vnd.microsoft.icon", "image/x-icon", "image/x-xbitmap", "image/x-png", "image/avif",
];

/// `kSupportedNonImageTypes`: документы вне `text/`, которые Chrome отрисовывает.
const NON_IMAGE_TYPES: [&str; 9] = [
    "image/svg+xml", "application/xml", "application/atom+xml", "application/rss+xml", "application/xhtml+xml",
    "application/json", "message/rfc822", "multipart/related", "multipart/x-mixed-replace",
];

/// `kSupportedJavascriptTypes`.
const JAVASCRIPT_TYPES: [&str; 16] = [
    "application/ecmascript", "application/javascript", "application/x-ecmascript", "application/x-javascript",
    "text/ecmascript", "text/javascript", "text/javascript1.0", "text/javascript1.1", "text/javascript1.2",
    "text/javascript1.3", "text/javascript1.4", "text/javascript1.5", "text/jscript", "text/livescript",
    "text/x-ecmascript", "text/x-javascript",
];

/// Контейнеры `media::internal::MimeUtil::AddSupportedMediaFormats` сборки Chrome 157
/// (`USE_PROPRIETARY_CODECS`, `ENABLE_HLS_DEMUXER`; `video/ogg` — кодек VP8 есть).
const MEDIA_TYPES: [&str; 25] = [
    "audio/wav", "audio/x-wav", "audio/webm", "video/webm", "audio/ogg", "video/ogg", "application/ogg", "audio/flac",
    "audio/mpeg", "audio/mp3", "audio/x-mp3", "audio/mp4", "video/mp4", "audio/matroska", "video/matroska",
    "audio/x-matroska", "video/x-matroska", "audio/aac", "audio/x-m4a", "video/x-m4v", "video/3gpp",
    "application/x-mpegurl", "application/vnd.apple.mpegurl", "audio/mpegurl", "audio/x-mpegurl",
];

/// `kUnsupportedTextTypes`: не отрисовываемые текстовые типы (`IsUnsupportedTextMimeType`).
const UNSUPPORTED_TEXT: [&str; 23] = [
    "text/calendar", "text/x-calendar", "text/x-vcalendar", "text/vcalendar", "text/vcard", "text/x-vcard",
    "text/directory", "text/ldif", "text/qif", "text/x-qif", "text/x-csv", "text/x-vcf", "text/rtf",
    "text/comma-separated-values", "text/csv", "text/tab-separated-values", "text/tsv", "text/ofx",
    "text/vnd.sun.j2me.app-descriptor", "text/x-ms-iqy", "text/x-ms-odc", "text/x-ms-rqy", "text/x-ms-contact",
];

/// `MIMETypeRegistry::IsSupportedImageMIMEType` (тип — в нижнем регистре ASCII).
pub(crate) fn is_supported_image(mime: &str) -> bool {
    IMAGE_TYPES.contains(&mime)
}

/// `blink::IsSupportedNonImageMimeType` (тип — в нижнем регистре ASCII, без параметров):
/// документы, сценарии, медиа (`media::IsSupportedMediaMimeType`), `text/*` кроме
/// неотрисовываемых и `application/*+json` (`net::MatchesMimeType`). Общего правила `+xml` нет.
pub(crate) fn is_supported_non_image(mime: &str) -> bool {
    NON_IMAGE_TYPES.contains(&mime)
        || JAVASCRIPT_TYPES.contains(&mime)
        || MEDIA_TYPES.contains(&mime)
        || (mime.starts_with("text/") && !UNSUPPORTED_TEXT.contains(&mime))
        || (mime.starts_with("application/") && mime.ends_with("+json"))
}

/// `blink::IsSupportedMimeType`: изображение или документ.
pub(crate) fn is_supported(mime: &str) -> bool {
    is_supported_image(mime) || is_supported_non_image(mime)
}

/// Тип `contentType` записи `resource`: сущность заголовка `header`, приведённая Blink
/// `MinimizedMIMEType` (`http_parsers.cc`; общий `*+xml` — флаг `SpecCompliantXmlMimeTypes`,
/// выключен); незнакомый тип — пусто.
pub(crate) fn minimized(header: &str) -> String {
    let mime = header.split([';', ',']).next().unwrap_or_default().trim().to_ascii_lowercase();
    let known = if JAVASCRIPT_TYPES.contains(&&*mime) {
        "text/javascript"
    } else if matches!(&*mime, "application/json" | "text/json") || mime.ends_with("+json") {
        "application/json"
    } else if mime == "image/svg+xml" {
        "image/svg+xml"
    } else if matches!(&*mime, "text/xml" | "application/xml") || (mime.starts_with("application/") && mime.ends_with("+xml")) {
        "application/xml"
    } else if is_supported(&mime) {
        return mime;
    } else {
        ""
    };
    known.into()
}

/// `kPrimaryMappings` (порядок важен: первое совпадение).
const PRIMARY: &[(&str, &str)] = &[
    ("video/webm", "webm"),
    ("audio/mpeg", "mp3"),
    ("application/wasm", "wasm"),
    ("application/x-chrome-extension", "crx"),
    ("application/xhtml+xml", "xhtml,xht,xhtm"),
    ("audio/flac", "flac"),
    ("audio/matroska", "mka"),
    ("audio/mp3", "mp3"),
    ("audio/ogg", "ogg,oga,opus"),
    ("audio/wav", "wav"),
    ("audio/webm", "webm"),
    ("audio/x-m4a", "m4a"),
    ("image/avif", "avif"),
    ("image/gif", "gif"),
    ("image/jpeg", "jpeg,jpg,jpe"),
    ("image/jxl", "jxl"),
    ("image/png", "png"),
    ("image/apng", "png,apng"),
    ("image/svg+xml", "svg,svgz"),
    ("image/webp", "webp"),
    ("multipart/related", "mht,mhtml"),
    ("text/css", "css"),
    ("text/html", "html,htm,shtml,shtm"),
    ("text/javascript", "js,mjs"),
    ("text/xml", "xml"),
    ("video/matroska", "mkv"),
    ("video/mp4", "mp4,m4v"),
    ("video/ogg", "ogv,ogm"),
    ("text/csv", "csv"),
];

/// `kSecondaryMappings` (порядок важен: первое совпадение).
const SECONDARY: &[(&str, &str)] = &[
    ("image/x-icon", "ico"),
    ("application/epub+zip", "epub"),
    ("application/font-woff", "woff"),
    ("application/gzip", "gz,tgz"),
    ("application/javascript", "js"),
    ("application/json", "json"),
    ("application/msword", "doc,dot"),
    ("application/octet-stream", "bin,exe,com"),
    ("application/pdf", "pdf"),
    ("application/pkcs7-mime", "p7m,p7c,p7z"),
    ("application/pkcs7-signature", "p7s"),
    ("application/postscript", "ps,eps,ai"),
    ("application/rdf+xml", "rdf"),
    ("application/rss+xml", "rss"),
    ("application/rtf", "rtf"),
    ("application/vnd.android.package-archive", "apk"),
    ("application/vnd.mozilla.xul+xml", "xul"),
    ("application/vnd.ms-excel", "xls"),
    ("application/vnd.ms-powerpoint", "ppt"),
    ("application/vnd.openxmlformats-officedocument.presentationml.presentation", "pptx"),
    ("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", "xlsx"),
    ("application/vnd.openxmlformats-officedocument.wordprocessingml.document", "docx"),
    ("application/x-gzip", "gz,tgz"),
    ("application/x-mpegurl", "m3u8"),
    ("application/x-shockwave-flash", "swf,swl"),
    ("application/x-tar", "tar"),
    ("application/x-x509-ca-cert", "cer,crt"),
    ("application/zip", "zip"),
    ("audio/webm", "weba"),
    ("image/bmp", "bmp"),
    ("image/jpeg", "jfif,pjpeg,pjp"),
    ("image/tiff", "tiff,tif"),
    ("image/vnd.microsoft.icon", "ico"),
    ("image/x-png", "png"),
    ("image/x-xbitmap", "xbm"),
    ("message/rfc822", "eml"),
    ("text/calendar", "ics"),
    ("text/html", "ehtml"),
    ("text/markdown", "md"),
    ("text/plain", "txt,text"),
    ("text/vtt", "vtt"),
    ("text/x-sh", "sh"),
    ("text/xml", "xsl,xbl,xslt"),
    ("video/mpeg", "mpeg,mpg,mpe"),
];

/// `net::GetWellKnownMimeTypeFromExtension`: расширение без точки, ASCII без учёта регистра;
/// пустое или с NUL — нет типа.
pub(crate) fn well_known_for_extension(ext: &str) -> Option<&'static str> {
    if ext.is_empty() || ext.contains('\0') {
        return None;
    }
    PRIMARY.iter().chain(SECONDARY.iter()).find_map(|(mime, exts)| {
        exts.split(',').any(|e| e.eq_ignore_ascii_case(ext)).then_some(*mime)
    })
}

#[cfg(test)]
mod tests {
    use super::{is_supported, is_supported_non_image};

    #[test]
    fn media_types_are_supported_documents() {
        for t in ["video/mp4", "audio/mpeg", "application/ogg", "video/x-matroska", "audio/aac", "video/3gpp"] {
            assert!(is_supported_non_image(t), "{t}");
        }
        for t in ["application/x-mpegurl", "application/vnd.apple.mpegurl", "audio/mpegurl", "audio/x-mpegurl"] {
            assert!(is_supported_non_image(t), "{t}");
        }
        for t in ["video/mpeg", "video/quicktime", "audio/midi", "application/dash+xml"] {
            assert!(!is_supported_non_image(t), "{t}");
        }
    }

    #[test]
    fn json_suffix_only_under_application() {
        assert!(is_supported_non_image("application/ld+json"));
        assert!(is_supported_non_image("application/+json"));
        assert!(!is_supported_non_image("image/foo+json"));
        assert!(!is_supported_non_image("model/gltf+json"));
        assert!(is_supported_non_image("text/foo+json"));
    }

    #[test]
    fn no_generic_xml_suffix() {
        assert!(!is_supported_non_image("application/foo+xml"));
        assert!(!is_supported_non_image("image/foo+xml"));
        assert!(is_supported_non_image("image/svg+xml"));
        assert!(is_supported_non_image("application/atom+xml"));
        assert!(is_supported_non_image("text/foo+xml"));
    }

    #[test]
    fn javascript_and_document_types() {
        assert!(is_supported_non_image("application/x-javascript"));
        assert!(is_supported_non_image("application/x-ecmascript"));
        assert!(is_supported_non_image("multipart/x-mixed-replace"));
        assert!(!is_supported_non_image("application/pdf"));
    }

    #[test]
    fn unsupported_text_types() {
        for t in ["text/x-ms-iqy", "text/x-ms-odc", "text/x-ms-rqy", "text/x-ms-contact", "text/csv"] {
            assert!(!is_supported(t), "{t}");
        }
        assert!(is_supported("text/markdown"));
    }
}
