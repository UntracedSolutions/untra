// Copyright 2012-2024 The Chromium Authors
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//    * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//    * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//    * Neither the name of Google LLC nor the names of its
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
// Перенесено из Chromium 157.0.8103.78: media/base/mime_util_internal.cc (AddSupportedMediaFormats,
//   kStringToCodecMap, ParseCodecStrings, ParseCodecHelper, AreSupportedCodecs, IsCodecSupported,
//   GetDefaultCodec), media/base/supported_types.cc (IsDefaultDecoderSupportedAudioType/VideoType),
//   media/base/video_codec_string_parsers.cc (ParseHEVCCodecId, ParseDolbyVisionCodecId),
//   media/base/audio_codecs.cc (ParseIamfCodecId), base/strings/string_number_conversions_internal.h.

//! `canPlayType` (Blink `HTMLMediaElement::GetSupportsType` → `MIMETypeRegistry::
//! SupportsMediaMIMEType` → `media::internal::MimeUtil` Chrome 157): разбор типа (`ContentType`),
//! таблица контейнеров и кодеков (`AddSupportedMediaFormats` сборки Chrome для настольных ОС),
//! строки кодеков (`ParseCodecHelper`), сложение исходов (`AreSupportedCodecs`, `IsCodecSupported`).
//!
//! Декодеры (`IsDecoderSupportedAudioType`/`VideoType`): то, что решает сборка, — по флагам сборки
//! Chrome для настольных ОС ([`built_in`]); то, что решает платформа (кэш платформенных декодеров
//! `GetSupplementalDecoder*Cache`: xHE-AAC, HEVC и Dolby Vision по профилю кодека), — только из
//! профиля: строка, которую снял эталон (`media.codecs`), отвечает как записано; кодек (с профилем
//! кодека), о котором в профиле есть ответ, поддержан по этому ответу; платформенный кодек без
//! ответа профиля не поддержан (пустой кэш, как у Chrome без платформенного декодера).

use untra_profile::types::{CanPlay, Codec as ProfileCodec};

/// Blink `MIMETypeRegistry::SupportsType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Support {
    No,
    Maybe,
    Probably,
}

impl Support {
    /// Значение `CanPlayTypeResult` (строкой — для тестов).
    #[cfg(test)]
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Support::No => "",
            Support::Maybe => "maybe",
            Support::Probably => "probably",
        }
    }
}

impl From<CanPlay> for Support {
    fn from(c: CanPlay) -> Self {
        match c {
            CanPlay::No => Support::No,
            CanPlay::Maybe => Support::Maybe,
            CanPlay::Probably => Support::Probably,
        }
    }
}

/// `MimeUtil::Codec` (без `MPEG_H_AUDIO`: разбор `mhm1.`/`mha1.` только при
/// `ENABLE_PLATFORM_MPEG_H_AUDIO`, которого нет в сборке для настольных ОС).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Codec {
    Pcm,
    Mp3,
    Mpeg2Aac,
    Mpeg4Aac,
    Mpeg4XheAac,
    Ac3,
    Eac3,
    Vorbis,
    Opus,
    Flac,
    Vp8,
    Vp9,
    Theora,
    Dts,
    Dtse,
    Dtsxp2,
    Ac4,
    Av1,
    H264,
    Hevc,
    DolbyVision,
    Iamf,
}

use Codec::*;

/// Декодер, о котором решает сборка Chrome для настольных ОС (`IsDefaultDecoderSupportedAudioType`/
/// `VideoType`): FFmpeg, libvpx, dav1d, iamf_tools (`media_use_iamf_tools`, `kIamfAudioDecoding`
/// включён по умолчанию). Theora, AC-3/E-AC-3, AC-4 и DTS — нет (флаги сборки выключены);
/// xHE-AAC (`IsDecoderAACSupported`), HEVC и Dolby Vision (`GetSupplementalDecoder*Cache`) —
/// платформенные: без ответа профиля не поддержаны.
fn built_in(c: Codec) -> bool {
    match c {
        Pcm | Mp3 | Mpeg2Aac | Mpeg4Aac | Vorbis | Opus | Flac | Vp8 | Vp9 | Av1 | H264 | Iamf => true,
        Mpeg4XheAac | Hevc | DolbyVision | Theora | Ac3 | Eac3 | Ac4 | Dts | Dtse | Dtsxp2 => false,
    }
}

/// Профиль H.264 (`VideoCodecProfile`, порядок значений Chromium).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum H264Profile {
    Baseline,
    Main,
    Extended,
    High,
    High10,
    High422,
    High444,
    ScalableBaseline,
    ScalableHigh,
    StereoHigh,
    MultiviewHigh,
}

/// Профиль HEVC (`VideoCodecProfile`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HevcProfile {
    Main,
    Main10,
    MainStillPicture,
    Rext,
    HighThroughput,
    MultiviewMain,
    ScalableMain,
    Main3d,
    ScreenExtended,
    ScalableRext,
    HighThroughputScreenExtended,
}

/// Профиль видео из строки кодека (`VideoType::profile`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VideoProfile {
    H264(H264Profile),
    Hevc(HevcProfile),
    /// Номер профиля Dolby Vision (`DOLBYVISION_PROFILEn`).
    DolbyVision(u8),
}

/// `MimeUtil::ParsedCodecResult` (то, что нужно сложению исходов).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Parsed {
    /// `None` — `INVALID_CODEC` (кодек не назван и не подразумевается).
    codec: Option<Codec>,
    ambiguous: bool,
    /// `None` — профиль неизвестен или у кодека его нет.
    video: Option<VideoProfile>,
}

impl Parsed {
    fn of(codec: Codec) -> Self {
        Parsed { codec: Some(codec), ambiguous: false, video: None }
    }
}

/// Кодеки контейнера (`AddSupportedMediaFormats` сборки Chrome для настольных ОС:
/// `USE_PROPRIETARY_CODECS`, `ENABLE_AV1_DECODER`, `ENABLE_PLATFORM_HEVC`, `ENABLE_IAMF_TOOLS`,
/// `ENABLE_HLS_DEMUXER`; AC-3/E-AC-3, AC-4, MPEG-H, DTS — только у сборок для cast/tvOS, их нет).
/// Dolby Vision в контейнерах MP4/Matroska у Chrome — только на Windows; на других ОС его декодера
/// нет в профиле, и ответ тот же — пустая строка. `Some(&[])` — кодек подразумевается
/// (`GetDefaultCodec`), `None` — тип не медиа.
fn container(mime: &str) -> Option<&'static [Codec]> {
    const WAV: &[Codec] = &[Pcm];
    const WEBM_AUDIO: &[Codec] = &[Opus, Vorbis];
    const WEBM: &[Codec] = &[Opus, Vorbis, Vp8, Vp9, Av1];
    const OGG_AUDIO: &[Codec] = &[Flac, Opus, Vorbis];
    const OGG: &[Codec] = &[Flac, Opus, Vorbis, Vp8];
    const MP3: &[Codec] = &[Mp3];
    const MP4_AUDIO: &[Codec] = &[Flac, Mp3, Opus, Mpeg2Aac, Mpeg4Aac, Mpeg4XheAac, Iamf];
    const MP4: &[Codec] =
        &[Flac, Mp3, Opus, Mpeg2Aac, Mpeg4Aac, Mpeg4XheAac, Iamf, Vp9, H264, Hevc, DolbyVision, Av1];
    const MKV_AUDIO: &[Codec] = &[Pcm, Flac, Mp3, Opus, Vorbis, Mpeg2Aac, Mpeg4Aac, Mpeg4XheAac];
    const MKV: &[Codec] = &[
        Pcm, Flac, Mp3, Opus, Vorbis, Mpeg2Aac, Mpeg4Aac, Mpeg4XheAac, Vp8, Vp9, H264, Hevc, DolbyVision, Av1,
    ];
    const AAC: &[Codec] = &[Mpeg2Aac, Mpeg4Aac, Mpeg4XheAac];
    const AVC_AAC: &[Codec] = &[Mpeg2Aac, Mpeg4Aac, Mpeg4XheAac, H264];
    const HLS: &[Codec] = &[H264, Mp3, Mpeg4Aac];
    Some(match mime {
        "audio/wav" | "audio/x-wav" => WAV,
        "audio/webm" => WEBM_AUDIO,
        "video/webm" => WEBM,
        "audio/ogg" => OGG_AUDIO,
        "video/ogg" | "application/ogg" => OGG,
        "audio/flac" | "audio/mp3" | "audio/x-mp3" | "audio/aac" => &[],
        "audio/mpeg" => MP3,
        "audio/mp4" => MP4_AUDIO,
        "video/mp4" => MP4,
        "audio/matroska" | "audio/x-matroska" => MKV_AUDIO,
        "video/matroska" | "video/x-matroska" => MKV,
        "audio/x-m4a" => AAC,
        "video/x-m4v" | "video/3gpp" => AVC_AAC,
        "application/x-mpegurl" | "application/vnd.apple.mpegurl" | "audio/mpegurl" | "audio/x-mpegurl" => HLS,
        _ => return None,
    })
}

/// `MimeUtil::GetDefaultCodec`.
fn default_codec(mime: &str) -> Option<Codec> {
    match mime {
        "audio/mpeg" | "audio/mp3" | "audio/x-mp3" => Some(Mp3),
        "audio/aac" => Some(Mpeg4Aac),
        "audio/flac" => Some(Flac),
        _ => None,
    }
}

/// `kStringToCodecMap`.
fn named(id: &str) -> Option<Codec> {
    Some(match id {
        "1" => Pcm,
        "mp3" | "mp4a.69" | "mp4a.6B" => Mp3,
        "mp4a.66" | "mp4a.67" | "mp4a.68" => Mpeg2Aac,
        "mp4a.40.2" | "mp4a.40.02" | "mp4a.40.5" | "mp4a.40.05" | "mp4a.40.29" => Mpeg4Aac,
        "mp4a.40.42" => Mpeg4XheAac,
        "ac-3" | "mp4a.a5" | "mp4a.A5" => Ac3,
        "ec-3" | "mp4a.a6" | "mp4a.A6" => Eac3,
        "vorbis" => Vorbis,
        "opus" | "Opus" => Opus,
        "flac" | "fLaC" => Flac,
        "vp8" | "vp8.0" => Vp8,
        "theora" => Theora,
        "dtsc" | "mp4a.a9" | "mp4a.A9" => Dts,
        "dtse" | "mp4a.ac" | "mp4a.AC" => Dtse,
        "dtsx" | "mp4a.b2" | "mp4a.B2" => Dtsxp2,
        "ac-4" | "mp4a.ae" | "mp4a.AE" => Ac4,
        _ => return None,
    })
}

/// `base::kWhitespaceASCII`.
fn is_ascii_ws(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0b' | '\x0c' | '\r' | ' ')
}

/// `base::TRIM_WHITESPACE`.
fn trim_ws(s: &str) -> &str {
    s.trim_matches(is_ascii_ws)
}

/// `base::SplitStringPiece(s, ".", TRIM_WHITESPACE, SPLIT_WANT_ALL)`.
fn split_dots(s: &str) -> Vec<&str> {
    s.split('.').map(trim_ws).collect()
}

/// `base::StringToUint` (основание 10) и `base::HexStringToUInt` (16): `StringToNumber` для
/// 32-битного без знака — `+` впереди допустим, пробелы впереди и `-` — нет, у основания 16 —
/// `0x`/`0X` при длине больше двух; переполнение — отказ.
fn string_to_u32(s: &str, radix: u32) -> Option<u32> {
    if s.starts_with(is_ascii_ws) {
        return None;
    }
    let s = s.strip_prefix('+').unwrap_or(s);
    let s = match s.get(..2) {
        Some("0x" | "0X") if radix == 16 && s.len() > 2 => &s[2..],
        _ => s,
    };
    if s.is_empty() {
        return None;
    }
    s.chars().try_fold(0u32, |v, c| v.checked_mul(radix)?.checked_add(c.to_digit(radix)?))
}

/// Поле из ровно `n` десятичных цифр.
fn digits(s: &str, n: usize) -> Option<u32> {
    (s.len() == n && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
}

/// Chromium `ParseNewStyleVp9CodecID`: `vp09.PP.LL.DD[.CC[.cp[.tc[.mc[.FF]]]]]`, поля — по две
/// цифры.
fn vp9_new_style(id: &str) -> bool {
    let f: Vec<&str> = id.split('.').collect();
    if !(4..=9).contains(&f.len()) || f[0] != "vp09" {
        return false;
    }
    let Some(v) = f[1..].iter().map(|x| digits(x, 2)).collect::<Option<Vec<u32>>>() else { return false };
    let (profile, level, depth) = (v[0], v[1], v[2]);
    if profile > 3 || ![10, 11, 20, 21, 30, 31, 40, 41, 50, 51, 52, 60, 61, 62].contains(&level) {
        return false;
    }
    if ![8, 10, 12].contains(&depth) {
        return false;
    }
    if let Some(&chroma) = v.get(3) {
        // 4:2:0 (0, 1) — профили 0 и 2, остальное — 1 и 3.
        if chroma > 3 || (profile % 2 == 0) != (chroma <= 1) {
            return false;
        }
    }
    v.get(7).is_none_or(|&full| full <= 1)
}

/// Chromium `ParseAv1CodecId`: `av01.P.LLT.DD[.M.CCC.cp.tc.mc.F]`.
fn av1(id: &str) -> bool {
    let f: Vec<&str> = id.split('.').collect();
    if (f.len() != 4 && f.len() != 10) || f[0] != "av01" {
        return false;
    }
    if digits(f[1], 1).is_none_or(|p| p > 2) {
        return false;
    }
    let lt = f[2];
    if lt.len() != 3 || digits(&lt[..2], 2).is_none_or(|l| l > 31) || !matches!(&lt[2..], "M" | "H") {
        return false;
    }
    if !matches!(f[3], "08" | "10" | "12") {
        return false;
    }
    if f.len() == 4 {
        return true;
    }
    digits(f[4], 1).is_some_and(|m| m <= 1)
        && digits(f[5], 3).is_some()
        && f[6..9].iter().all(|x| digits(x, 2).is_some())
        && digits(f[9], 1).is_some_and(|r| r <= 1)
}

/// Chromium `ParseAVCCodecId`: `avc1.PPCCLL`/`avc3.PPCCLL` (шестнадцатеричные).
fn avc(id: &str) -> Option<(H264Profile, u32)> {
    let hex = id.strip_prefix("avc1.").or_else(|| id.strip_prefix("avc3."))?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(hex, 16).ok()?;
    let (profile_idc, constraints, level) = (v >> 16, (v >> 8) & 0xff, v & 0xff);
    if constraints & 3 != 0 {
        return None;
    }
    use H264Profile::*;
    let mut p = match profile_idc {
        66 => Baseline,
        77 => Main,
        83 => ScalableBaseline,
        86 => ScalableHigh,
        88 => Extended,
        100 => High,
        110 => High10,
        118 => MultiviewHigh,
        122 => High422,
        128 => StereoHigh,
        244 => High444,
        _ => return None,
    };
    if constraints & 0x20 != 0 && p > Extended {
        p = Extended;
    }
    if constraints & 0x40 != 0 && p > Main {
        p = Main;
    }
    if constraints & 0x80 != 0 && p > Baseline {
        p = Baseline;
    }
    Some((p, level))
}

/// Chromium `IsValidH264Level`.
fn valid_h264_level(l: u32) -> bool {
    matches!(l, 10..=13 | 20..=22 | 30..=32 | 40..=42 | 50..=52 | 60..=62)
}

/// Chromium `ParseHEVCCodecId` (`kHEVCRextCodecStringParsing` включён по умолчанию):
/// `hev1`/`hvc1` `.[A-C]?P.C.[LH]L[.B…]`, до шести байтов ограничений.
fn hevc(id: &str) -> Option<HevcProfile> {
    use HevcProfile::*;
    if !id.starts_with("hev1.") && !id.starts_with("hvc1.") {
        return None;
    }
    // Префикс, профиль `.A12`, флаги совместимости `.FFFFFFFF`, ярус и уровень `.H120`,
    // шесть байтов ограничений через точку.
    if id.len() > 5 + 4 + 9 + 5 + 18 {
        return None;
    }
    let elem = split_dots(id);
    if elem.len() < 4 {
        return None;
    }
    let idc = elem[1].strip_prefix(['A', 'B', 'C']).unwrap_or(elem[1]);
    let idc = string_to_u32(idc, 10).filter(|&v| v <= 0x1f)?;
    let flags = string_to_u32(elem[2], 16)?;
    // Порядок проверок Chromium: совпавшая позже перекрывает раннюю.
    let mut profile = None;
    for (i, bit, p) in [
        (11, 2048, HighThroughputScreenExtended),
        (10, 1024, ScalableRext),
        (9, 512, ScreenExtended),
        (8, 256, Main3d),
        (7, 128, ScalableMain),
        (6, 64, MultiviewMain),
        (5, 32, HighThroughput),
        (4, 16, Rext),
        (2, 4, Main10),
        (1, 2, Main),
        (3, 8, MainStillPicture),
    ] {
        if idc == i || flags & bit != 0 {
            profile = Some(p);
        }
    }
    let profile = profile?;
    let level = elem[3].strip_prefix(['L', 'H'])?;
    string_to_u32(level, 10).filter(|&v| v <= 0xff)?;
    if elem.len() > 10 {
        return None;
    }
    let mut constraint = [0u32; 6];
    for (c, e) in constraint.iter_mut().zip(&elem[4..]) {
        *c = string_to_u32(e, 16).filter(|&v| v <= 0xff)?;
    }
    if profile == Rext {
        let max_bits = (constraint[0] >> 1) & 0b111;
        let max_422 = constraint[0] & 1 != 0;
        let max_420 = constraint[1] >> 7 != 0;
        let max_monochrome = (constraint[1] >> 6) & 1 != 0;
        if !matches!(max_bits, 0b000 | 0b100 | 0b110 | 0b111)
            || (max_monochrome && (!max_422 || !max_420))
            || (max_420 && !max_422)
        {
            return None;
        }
    }
    Some(profile)
}

/// Chromium `ParseDolbyVisionCodecId`: `dva1`/`dvav` (профили 0, 9), `dvh1`/`dvhe` (5, 7, 8, 20),
/// `dav1` (10) `.PP.LL`; номер профиля.
fn dolby_vision(id: &str) -> Option<u8> {
    let avc = id.starts_with("dva1.") || id.starts_with("dvav.");
    let hevc = id.starts_with("dvh1.") || id.starts_with("dvhe.");
    let av1 = id.starts_with("dav1.");
    if !avc && !hevc && !av1 {
        return None;
    }
    if id.len() > 5 + 1 + 2 + 1 + 2 {
        return None;
    }
    let elem = split_dots(id);
    if elem.len() != 3 {
        return None;
    }
    let two = |s: &str| if s.len() == 2 { string_to_u32(s, 10) } else { None };
    let profile = two(elem[1]).filter(|&p| p <= 20)?;
    let matches_fourcc = match profile {
        0 | 9 => avc,
        5 | 7 | 8 | 20 => hevc,
        10 => av1,
        _ => false,
    };
    if !matches_fourcc {
        return None;
    }
    two(elem[2]).filter(|l| (1..=13).contains(l))?;
    u8::try_from(profile).ok()
}

/// Chromium `ParseIamfCodecId`: `iamf.PPP.AAA.codec`, `codec` — `opus`, `flac`, `ipcm` или
/// `mp4a.40.2`; просто `iamf` тоже допустим.
fn iamf(id: &str) -> bool {
    if !id.starts_with("iamf") {
        return false;
    }
    if id == "iamf" {
        return true;
    }
    if id.len() > 4 + 1 + 3 + 1 + 3 + 1 + 9 {
        return false;
    }
    let elem = split_dots(id);
    if elem.len() < 4 || elem[0] != "iamf" {
        return false;
    }
    let profile = |s: &str| s.len() == 3 && string_to_u32(s, 10).is_some_and(|v| v <= 0xff);
    if !profile(elem[1]) || !profile(elem[2]) {
        return false;
    }
    let codec = elem[3].to_ascii_lowercase();
    if !matches!(codec.as_str(), "opus" | "mp4a" | "flac" | "ipcm") {
        return false;
    }
    // AAC-LC: `mp4a.40.2`.
    codec != "mp4a"
        || (elem.len() == 6
            && elem[4].len() == 2
            && string_to_u32(elem[4], 16) == Some(0x40)
            && elem[5].len() == 1
            && string_to_u32(elem[5], 16) == Some(2))
}

/// `MimeUtil::ParseCodecHelper`.
fn parse_codec(mime: &str, id: &str) -> Option<Parsed> {
    if let Some(c) = named(id) {
        return Some(Parsed::of(c));
    }
    if id == "avc1" || id == "avc3" {
        return Some(Parsed { ambiguous: true, ..Parsed::of(H264) });
    }
    if id == "mp4a.40" {
        return Some(Parsed { ambiguous: true, ..Parsed::of(Mpeg4Aac) });
    }
    if vp9_new_style(id) {
        return Some(Parsed::of(Vp9));
    }
    // `ParseLegacyVp9CodecID`: профиль не назван.
    if mime == "video/webm" && (id == "vp9" || id == "vp9.0") {
        return Some(Parsed { ambiguous: true, ..Parsed::of(Vp9) });
    }
    if av1(id) {
        return Some(Parsed::of(Av1));
    }
    if let Some((p, level)) = avc(id) {
        return Some(Parsed {
            codec: Some(H264),
            ambiguous: !valid_h264_level(level),
            video: Some(VideoProfile::H264(p)),
        });
    }
    if let Some(p) = hevc(id) {
        return Some(Parsed { video: Some(VideoProfile::Hevc(p)), ..Parsed::of(Hevc) });
    }
    if let Some(p) = dolby_vision(id) {
        return Some(Parsed { video: Some(VideoProfile::DolbyVision(p)), ..Parsed::of(DolbyVision) });
    }
    if iamf(id) {
        return Some(Parsed::of(Iamf));
    }
    None
}

/// `MimeUtil::ParseCodecStrings` (тип уже в нижнем регистре и не пуст).
fn parse_codecs(mime: &str, codecs: &[&str]) -> Option<Vec<Parsed>> {
    let valid = container(mime)?;
    if valid.is_empty() {
        if !codecs.is_empty() {
            return None;
        }
        return Some(vec![Parsed::of(default_codec(mime)?)]);
    }
    if codecs.is_empty() {
        let codec = default_codec(mime);
        return Some(vec![Parsed { codec, ambiguous: codec.is_none(), video: None }]);
    }
    codecs
        .iter()
        .map(|id| parse_codec(mime, id).filter(|p| p.codec.is_some_and(|c| valid.contains(&c))))
        .collect()
}

/// `MIMETypeRegistry::SupportsMediaMIMEType` → `MimeUtil::IsSupportedMediaFormat`;
/// `decoder` — есть ли декодер кодека (`IsDecoderSupportedAudioType`/`VideoType`).
fn supports(mime: &str, codecs: &str, decoder: &dyn Fn(&Parsed) -> bool) -> Support {
    // `SplitCodecs`: кавычки по краям, части через запятую без пробелов по краям.
    let codecs = codecs.trim_matches('"');
    let list: Vec<&str> = if codecs.is_empty() { Vec::new() } else { codecs.split(',').map(trim_ws).collect() };
    let mime = mime.to_ascii_lowercase();
    if mime.is_empty() && list.is_empty() {
        return Support::No;
    }
    let Some(parsed) = parse_codecs(&mime, &list) else { return Support::No };
    if list.is_empty() && parsed.len() == 1 && parsed[0].codec.is_none() {
        return Support::Maybe;
    }
    let mut combined = Support::Probably;
    for p in parsed {
        let Some(codec) = p.codec else { return Support::No };
        // Неоднозначный H.264 — Baseline (уровень декодеру не важен).
        let h264 = match p.video {
            Some(VideoProfile::H264(h)) => Some(h),
            _ if p.ambiguous && codec == H264 => Some(H264Profile::Baseline),
            _ => None,
        };
        // `IsCodecSupported`.
        if !decoder(&p) {
            return Support::No;
        }
        let ambiguous_platform = codec == H264
            && !matches!(
                h264,
                Some(H264Profile::Baseline | H264Profile::Main | H264Profile::High | H264Profile::High10)
            );
        if ambiguous_platform || (p.ambiguous && codec != Vp9) {
            combined = Support::Maybe;
        }
    }
    combined
}

/// Blink `ContentType`: тип до `;` и параметр `codecs` (имя без учёта регистра, значение без
/// пробелов по краям и без кавычек).
fn content_type(s: &str) -> (String, String) {
    let s = strip_wtf_ws(s);
    let ty = match s.find(';') {
        Some(i) => strip_wtf_ws(&s[..i]),
        None => s,
    };
    let mut params = Vec::new();
    let (mut start, mut quote) = (0, false);
    for (i, c) in s.char_indices() {
        if !quote && c == ';' {
            if i != start {
                params.push(&s[start..i]);
            }
            start = i + 1;
        } else if c == '"' {
            quote = !quote;
        }
    }
    if start != s.len() {
        params.push(&s[start..]);
    }
    let mut codecs = String::new();
    for p in params {
        let p = strip_wtf_ws(p);
        if let Some(eq) = p.find('=')
            && strip_wtf_ws(&p[..eq]).eq_ignore_ascii_case("codecs")
        {
            codecs = strip_wtf_ws(&p[eq + 1..]).replace('"', "");
            break;
        }
    }
    (ty.to_owned(), codecs)
}

/// WTF `StripWhiteSpace` (`IsSpaceOrNewline`: пробельные ASCII и Юникода).
fn strip_wtf_ws(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_ascii_whitespace() || c == '\u{0b}' || (!c.is_ascii() && c.is_whitespace()))
}

/// Ключ ответа о декодере: кодек, у HEVC и Dolby Vision — с профилем (кэш платформенных
/// декодеров `GetSupplementalDecoderVideoProfileCache` отвечает по профилю кодека).
fn decoder_key(p: &Parsed) -> Option<(Codec, Option<VideoProfile>)> {
    let codec = p.codec?;
    Some((codec, if matches!(codec, Hevc | DolbyVision) { p.video } else { None }))
}

/// Ответ `canPlayType(type)` по кодекам профиля.
pub(crate) fn can_play_type(profile: &[ProfileCodec], s: &str) -> Support {
    if let Some(c) = profile.iter().find(|c| c.kind == s) {
        return c.can_play.into();
    }
    // Декодеры, о которых профиль знает: строка эталона с одним кодеком.
    let known: Vec<_> = profile
        .iter()
        .filter_map(|c| {
            let (ty, codecs) = content_type(&c.kind);
            let codecs = codecs.trim_matches('"');
            let list: Vec<&str> = if codecs.is_empty() { Vec::new() } else { codecs.split(',').map(trim_ws).collect() };
            let parsed = parse_codecs(&ty.to_ascii_lowercase(), &list)?;
            match parsed.as_slice() {
                [p] => Some((decoder_key(p)?, c.can_play != CanPlay::No)),
                _ => None,
            }
        })
        .collect();
    let decoder = |p: &Parsed| {
        let key = decoder_key(p);
        match known.iter().find(|k| Some(k.0) == key) {
            Some(&(_, ok)) => ok,
            None => p.codec.is_some_and(built_in),
        }
    };
    let (ty, codecs) = content_type(s);
    // Blink `GetSupportsType`; `ToLowerASCIIOrEmpty`: не-ASCII тип — пустой.
    // Проверка ASCII — до понижения регистра (U+212A не должен стать `k`).
    if !ty.is_ascii() {
        return Support::No;
    }
    let ty = ty.to_ascii_lowercase();
    if ty.is_empty() || ty == "application/octet-stream" {
        return Support::No;
    }
    // `ToASCIIOrEmpty(codecs)`.
    let codecs = if codecs.is_ascii() { codecs } else { String::new() };
    supports(&ty, &codecs, &decoder)
}

/// Принимает ли `MediaSource` тип `s` (Blink `IsTypeSupportedInternal` с обязательными кодеками):
/// `canPlayType` не пуст, а пару «тип — кодек» разбирает `StreamParserFactory`. Строка из
/// `listed` (ответы эталона «да») принята сразу.
pub(crate) fn media_source_type(profile: &[ProfileCodec], listed: &[String], s: &str) -> bool {
    let (ty, codecs) = content_type(s);
    if ty.is_empty() {
        return false;
    }
    if listed.iter().any(|t| t == s) {
        return true;
    }
    let codecs = codecs.trim_matches('"');
    let list: Vec<&str> = if codecs.is_empty() { Vec::new() } else { codecs.split(',').map(trim_ws).collect() };
    let mime = ty.to_ascii_lowercase();
    // `video/mp2t` в `canPlayType` не входит: разборщик MPEG-2 TS есть только у источника;
    // сравнение с учётом регистра (`media_source.cc:572`).
    if ty == "video/mp2t" {
        return list.iter().all(|id| {
            parse_codec(&mime, id)
                .is_some_and(|p| !p.ambiguous && matches!(p.codec, Some(H264 | Mpeg2Aac | Mpeg4Aac | Mpeg4XheAac | Mp3)))
        });
    }
    if can_play_type(profile, s) == Support::No {
        return false;
    }
    let webm_audio = |id: &str| matches!(id, "vorbis" | "opus" | "Opus");
    let webm = |id: &str| webm_audio(id) || matches!(id, "vp8" | "vp9") || id.starts_with("vp09.") || id.starts_with("av01.");
    let mp4_audio = |id: &str| {
        matches!(id, "flac" | "fLaC" | "opus" | "Opus" | "mp4a.67" | "iamf")
            || id.starts_with("mp4a.40.")
            || id.starts_with("iamf.")
    };
    let mp4 = |id: &str| {
        mp4_audio(id) || ["vp09.", "avc1.", "avc3.", "hev1.", "hvc1.", "av01."].iter().any(|p| id.starts_with(p))
    };
    let parser: &dyn Fn(&str) -> bool = match mime.as_str() {
        "audio/mpeg" | "audio/aac" => return list.is_empty(),
        "audio/webm" => &webm_audio,
        "video/webm" => &webm,
        "audio/mp4" => &mp4_audio,
        "video/mp4" => &mp4,
        _ => return false,
    };
    !list.is_empty() && list.iter().all(|id| parser(id))
}

/// Формат со своими метками времени (Blink `SourceBuffer::SetMode`, `generate_timestamps_flag`):
/// у `audio/mpeg` и `audio/aac` меток в потоке нет.
pub(crate) fn generates_timestamps(s: &str) -> bool {
    matches!(content_type(s).0.to_ascii_lowercase().as_str(), "audio/mpeg" | "audio/aac")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> Vec<ProfileCodec> {
        [
            ("video/mp4; codecs=\"avc1.42E01E\"", CanPlay::Probably),
            ("video/webm; codecs=\"vp8\"", CanPlay::Probably),
            ("audio/mpeg", CanPlay::Probably),
            ("video/ogg; codecs=\"theora\"", CanPlay::No),
            ("video/mp4; codecs=\"hvc1.1.6.L93.B0\"", CanPlay::No),
        ]
        .into_iter()
        .map(|(k, c)| ProfileCodec { kind: k.into(), can_play: c })
        .collect()
    }

    fn q(s: &str) -> &'static str {
        can_play_type(&profile(), s).as_str()
    }

    /// Ответы `MediaSource.isTypeSupported` Chrome 157.
    #[test]
    fn media_source_types() {
        for (s, want) in [
            ("", false),
            ("video/webm", false),
            ("video/mp4", false),
            ("audio/mpeg", true),
            ("audio/mp4; codecs=\"mp4a.66\"", false),
            ("audio/mp4; codecs=\"iamf.000.000.Opus\"", true),
            ("audio/mp4; codecs=\"avc1.42E01E\"", false),
            ("video/mp4; codecs=\"avc1\"", false),
            ("video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"", true),
            ("video/mp4; codecs=\"avc3.42E01E\"", true),
            ("video/mp4; codecs=\"hvc1.1.6.L93.B0\"", false),
            ("video/mp4; codecs=\"vp09.00.10.08\"", true),
            ("video/mp4; codecs=\"vp9\"", false),
            ("video/mp4; codecs=\"av01.0.05M.08\"", true),
            ("video/webm; codecs=\"vp9\"", true),
            ("video/webm; codecs=\"vp9.0\"", false),
            ("video/webm; codecs=\"vp8.0\"", false),
            ("video/webm; codecs=\"vp8,vorbis,opus\"", true),
            ("audio/webm; codecs=\"vp8\"", false),
            ("audio/webm; codecs=\"Opus\"", true),
            ("video/x-m4v; codecs=\"avc1.42E01E\"", false),
            ("video/webm; codecs=\"vp8\"; foo=bar", true),
            ("text/html", false),
            ("video/mp2t", true),
            ("VIDEO/MP2T", false),
            ("AUDIO/MPEG", true),
        ] {
            assert_eq!(media_source_type(&profile(), &[], s), want, "{s}");
        }
        assert!(media_source_type(&[], &["video/mp2t; codecs=\"x\"".into()], "video/mp2t; codecs=\"x\""));
    }

    #[test]
    fn profile_and_containers() {
        assert_eq!(q("video/mp4; codecs=\"avc1.42E01E\""), "probably");
        assert_eq!(q("video/ogg; codecs=\"theora\""), "");
        assert_eq!(q("video/mp4"), "maybe");
        assert_eq!(q("VIDEO/WEBM"), "maybe");
        assert_eq!(q("audio/mp3"), "probably");
        assert_eq!(q("audio/flac"), "probably");
        assert_eq!(q("audio/mp3; codecs=mp3"), "");
        assert_eq!(q("application/octet-stream"), "");
        assert_eq!(q("video/x-unknown"), "");
        assert_eq!(q(""), "");
        // U+212A KELVIN SIGN: не-ASCII тип — пустой (Unicode-понижение дало бы `matroska`).
        assert_eq!(q("video/matroska"), "maybe");
        assert_eq!(q("video/matro\u{212A}a"), "");
    }

    #[test]
    fn codec_strings() {
        assert_eq!(q("video/mp4; codecs=\"avc1.4D401E, mp4a.40.2\""), "probably");
        assert_eq!(q("video/mp4; codecs=avc1"), "maybe");
        assert_eq!(q("video/mp4; codecs=\"avc1.42E0FF\""), "maybe");
        assert_eq!(q("video/mp4; codecs=\"avc1.7A0028\""), "maybe");
        assert_eq!(q("audio/mp4; codecs=\"mp4a.40\""), "maybe");
        assert_eq!(q("video/webm; codecs=\"vp9\""), "probably");
        assert_eq!(q("video/mp4; codecs=\"vp9\""), "");
        assert_eq!(q("video/webm; codecs=\"vp09.00.10.08\""), "probably");
        assert_eq!(q("video/webm; codecs=\"vp09.00.10.08.02\""), "");
        assert_eq!(q("video/mp4; codecs=\"av01.0.04M.08\""), "probably");
        assert_eq!(q("video/webm; codecs=\"vorbis, vp8\""), "probably");
        assert_eq!(q("audio/webm; codecs=vp8"), "");
        assert_eq!(q("video/mp4; codecs=\"hev1.1.6.L93.B0\""), "");
        assert_eq!(q("audio/mp4; codecs=\"ec-3\""), "");
        assert_eq!(q("audio/ogg; codecs=\"opus\""), "probably");
        assert_eq!(q("audio/wav; codecs=\"1\""), "probably");
        assert_eq!(q("audio/wav; codecs=\"2\""), "");
    }

    /// Флаги сборки Chrome для настольных ОС: AC-3/E-AC-3, AC-4, MPEG-H, DTS — не в контейнерах;
    /// IAMF — только в MP4 (`ENABLE_IAMF_TOOLS`), декодер встроен (`kIamfAudioDecoding`).
    #[test]
    fn desktop_build_flags() {
        for s in [
            "audio/mp4; codecs=\"ac-3\"",
            "video/mp4; codecs=\"ec-3\"",
            "audio/mp4; codecs=\"ac-4\"",
            "audio/mp4; codecs=\"ac-4.02.01.01\"",
            "audio/mp4; codecs=\"mhm1.0x0D\"",
            "audio/mp4; codecs=\"mha1.0x0D\"",
            "audio/mp4; codecs=\"dtsc\"",
            "video/matroska; codecs=\"dtsx\"",
            "audio/mp4; codecs=\"mp4a.A5\"",
            "audio/matroska; codecs=\"iamf.000.000.opus\"",
            "audio/webm; codecs=\"iamf\"",
            "audio/mp4; codecs=\"iamf.000.000.mp4a.40.5\"",
        ] {
            assert_eq!(q(s), "", "{s}");
        }
        for s in [
            "audio/mp4; codecs=\"iamf\"",
            "audio/mp4; codecs=\"iamf.000.000.opus\"",
            "video/mp4; codecs=\"iamf.001.001.ipcm\"",
            "audio/mp4; codecs=\"iamf.000.000.mp4a.40.2\"",
            "audio/mp4; codecs=\"iamf.255.255.fLaC, mp4a.40.2\"",
        ] {
            assert_eq!(q(s), "probably", "{s}");
        }
    }

    /// Платформенные декодеры (xHE-AAC, HEVC и Dolby Vision по профилю кодека) — только из
    /// профиля; без ответа профиля — пустой кэш, не поддержаны.
    #[test]
    fn platform_decoders_from_profile() {
        let none: Vec<ProfileCodec> = Vec::new();
        let some: Vec<ProfileCodec> = [
            ("video/mp4; codecs=\"hev1.1.6.L93.B0\"", CanPlay::Probably),
            ("video/mp4; codecs=\"dvh1.05.06\"", CanPlay::Probably),
            ("audio/mp4; codecs=\"mp4a.40.42\"", CanPlay::Probably),
        ]
        .into_iter()
        .map(|(k, c)| ProfileCodec { kind: k.into(), can_play: c })
        .collect();
        let q = |p: &[ProfileCodec], s: &str| can_play_type(p, s).as_str();
        for s in ["video/mp4; codecs=\"hvc1.1.6.L120.90\"", "video/mp4; codecs=\"dvhe.05.09\"", "audio/mp4; codecs=\"mp4a.40.42\""] {
            assert_eq!(q(&none, s), "", "{s}");
            assert_eq!(q(&some, s), "probably", "{s}");
        }
        // Main и Main 10 — разные профили кэша; Dolby Vision 8 — не 5.
        assert_eq!(q(&some, "video/matroska; codecs=\"hev1.0.6.L93.B0\""), "probably");
        assert_eq!(q(&some, "video/mp4; codecs=\"hev1.2.4.L93.B0\""), "");
        assert_eq!(q(&some, "video/mp4; codecs=\"dvh1.08.06\""), "");
        assert_eq!(q(&some, "video/mp4; codecs=\"hev1.1.6.L93.B0, mp4a.40.42\""), "probably");
        assert_eq!(q(&some, "audio/mp4; codecs=\"mp4a.40.2\""), "probably");
        assert_eq!(q(&some, "video/webm; codecs=\"hev1.1.6.L93.B0\""), "");
    }

    #[test]
    fn string_to_number() {
        assert_eq!(string_to_u32("+5", 10), Some(5));
        assert_eq!(string_to_u32("0x1F", 16), Some(0x1f));
        assert_eq!(string_to_u32("+0x1F", 16), Some(0x1f));
        assert_eq!(string_to_u32("0x", 16), None);
        assert_eq!(string_to_u32("FFFFFFFF", 16), Some(u32::MAX));
        assert_eq!(string_to_u32("100000000", 16), None);
        assert_eq!(string_to_u32("4294967296", 10), None);
        for bad in ["", "+", "-1", " 1", "1 ", "1F", "\u{0661}"] {
            assert_eq!(string_to_u32(bad, 10), None, "{bad:?}");
        }
    }

    /// Chromium `ParseHEVCCodecIdTest` (video_codec_string_parsers_unittest.cc).
    #[test]
    fn hevc_codec_ids() {
        use HevcProfile::*;
        for bad in [
            "hvc1", "hev1", "hvc1.", "hvc1..", "hvc1...", "hvc1....", "hvc1.1", "hvc1.1.", "hvc1.1..", "hvc1.1...",
            "hvc1.1.6", "hvc1.1.6.", "hvc1.1.6..", "hvc1.1.6...", "hvc1.1..L93", "hvc1.1..L93.", "hvc1.1..L93..",
            "hvc1..6", "hvc1..6.", "hvc1..6..", "hvc1..6...", "hvc1..6.L93", "hvc1..6.L93.", "hvc1..6.L93..",
            "hvc1.1.6.L93.", "hvc1.1.6.L93..", "hvc1.1.6.L93...", "hvc1.1.6.L93....", "hvc1.1.6.L93.....",
            "hvc1.1.6.L93......", "hvc1.1.6.L93.......", "hvc1.1.6.L93.......0", "hvc1.1.6.L93.0.",
            "hvc1.1.6.L93.0..", "hvc1.1.6.L93.0..0", "hvc1.1.6.L93.0..0.0.0.0.0", "hvc1.1.6.L93.0.0.0.0.0.0.",
            "hvc1.D1.6.L93.B0", "hvc1.4.10.L93.90.C8", "hvc1.4.10.L93.99.48", "hvc1.12.1000.L93.B0",
            "hvc1.12.0.L93.B0", "hvc1.0.1000.L93.B0", "hvc1.-1.6.L93.B0", "hvc1.32.6.L93.B0", "hvc1.999.6.L93.B0",
            "hvc1.A.6.L93.B0", "hvc1.1F.6.L93.B0", "hvc1.1.100000000.L93.B0", "hvc1.1.FFFFFFFFF.L93.B0",
            "hvc1.1.-1.L93.B0", "hvc1.1.0G.L93.B0", "hvc1.1.0.93.B0", "hvc1.1.0.A93.B0", "hvc1.1.6.L256.B0",
            "hvc1.1.6.L999.B0", "hvc1.1.6.L-1.B0", "hvc1.1.6.L0.FF.FF.FF.FF.FF.FF.0", "hvc1.1.6.L0.100",
            "hvc1.1.6.L0.1FF", "hvc1.1.6.L0.-1",
        ] {
            assert_eq!(hevc(bad), None, "{bad}");
        }
        for good in [
            "hev1.1.6.L93.B0", "hev1.1.6.L93", "hvc1.A1.6.L93.B0", "hvc1.B1.6.L93.B0", "hvc1.C1.6.L93.B0",
            "hvc1.31.6.L93.B0", "hvc1.1.FF.L93.B0", "hvc1.1.FFFF.L93.B0", "hvc1.1.FFFFFFFF.L93.B0",
            "hvc1.1.0.H93.B0", "hvc1.1.6.L0.B0", "hvc1.1.6.L1.B0", "hvc1.1.6.L150.B0", "hvc1.1.6.L255.B0",
            "hvc1.1.6.L0.0.0.0.0.0.0", "hvc1.1.6.L0.00.00.00.00.00.00", "hvc1.1.6.L0.12", "hvc1.1.6.L0.12.34.56",
            "hvc1.1.6.L0.12.34.56.78.9A.BC", "hvc1.1.6.L0.FF.FF.FF.FF.FF.FF",
        ] {
            assert!(hevc(good).is_some(), "{good}");
        }
        let cases: &[(HevcProfile, &[&str])] = &[
            (Main, &["hvc1.1.6.L93.B0", "hvc1.1.0.L93.B0", "hvc1.0.6.L93.B0"]),
            (Main10, &["hvc1.2.4.L93.B0", "hvc1.2.0.L93.B0", "hvc1.0.4.L93.B0"]),
            (MainStillPicture, &["hvc1.3.E.L93.B0", "hvc1.0.E.L93.B0", "hvc1.3.0.L93.B0"]),
            (
                Rext,
                &[
                    "hvc1.4.10.L93.B0", "hvc1.4.0.L93.B0", "hvc1.0.10.L93.B0", "hvc1.4.10.L93.9E.28",
                    "hvc1.4.10.L93.9D.8", "hvc1.4.10.L93.9C.20", "hvc1.4.10.L93.99.A0", "hvc1.4.10.L93.99.88",
                    "hvc1.4.0.L93.99.8", "hvc1.4.0.L93.98.8", "hvc1.4.10.L93.91.C8", "hvc1.4.10.L93.90.28",
                ],
            ),
            (HighThroughput, &["hvc1.5.20.L93.B0", "hvc1.5.0.L93.B0", "hvc1.0.20.L93.B0"]),
            (MultiviewMain, &["hvc1.6.40.L93.B0", "hvc1.6.0.L93.B0", "hvc1.0.40.L93.B0"]),
            (ScalableMain, &["hvc1.7.80.L93.B0", "hvc1.7.0.L93.B0", "hvc1.0.80.L93.B0"]),
            (Main3d, &["hvc1.8.100.L93.B0", "hvc1.8.0.L93.B0", "hvc1.0.100.L93.B0"]),
            (ScreenExtended, &["hvc1.9.200.L93.B0", "hvc1.9.0.L93.B0", "hvc1.0.200.L93.B0"]),
            (ScalableRext, &["hvc1.10.400.L93.B0", "hvc1.10.0.L93.B0", "hvc1.0.400.L93.B0"]),
            (HighThroughputScreenExtended, &["hvc1.11.800.L93.B0", "hvc1.11.0.L93.B0", "hvc1.0.800.L93.B0"]),
        ];
        for (profile, ids) in cases {
            for id in *ids {
                assert_eq!(hevc(id), Some(*profile), "{id}");
            }
        }
    }

    /// Chromium `ParseDolbyVisionCodecIdTest` (video_codec_string_parsers_unittest.cc).
    #[test]
    fn dolby_vision_codec_ids() {
        for (id, profile) in [
            ("dvav.00.07", 0),
            ("dva1.00.07", 0),
            ("dvhe.05.07", 5),
            ("dvh1.05.07", 5),
            ("dvhe.07.07", 7),
            ("dvh1.20.07", 20),
            ("dav1.10.07", 10),
        ] {
            assert_eq!(dolby_vision(id), Some(profile), "{id}");
        }
        for bad in [
            "dvav.04.07", "dva1.04.07", "dvav.05.07", "dva1.05.07", "dvav.07.07", "dva1.07.07", "dvhe.00.07",
            "dvh1.00.07", "dav1.05.07", "dav1.07.07", "dvav.01.07", "dvhe.02.07", "dvhe.03.07", "dvhe.04.07",
            "dvhe.06.07", "dvhe.05.00", "dvhe.05.14", "dvhe.05.20", "dvhe.05.99", "dvhe", "dvhe.", "dvhe..",
            "dvhe...", "dvhe....", "dvhe.5", "dvhe.5.", "dvhe.5..", "dvhe.5...", "dvhe.5.7", "dvhe.5.7.",
            "dvhe.5.7..", "dvhe.5.7...", "dvhe.05.7", "dvhe.05.007", "dvhe..5",
        ] {
            assert_eq!(dolby_vision(bad), None, "{bad}");
        }
    }

    /// Chromium `ParseIamfCodecIdTest` (audio_codecs_unittest.cc).
    #[test]
    fn iamf_codec_ids() {
        for good in [
            "iamf.000.000.opus", "iamf.000.000.Opus", "iamf.000.000.mp4a.40.2", "iamf.000.000.flac",
            "iamf.000.000.fLaC", "iamf.000.000.ipcm", "iamf.001.001.ipcm", "iamf.000.001.ipcm", "iamf.001.000.ipcm",
            "iamf.001.002.ipcm", "iamf.255.255.ipcm",
        ] {
            assert!(iamf(good), "{good}");
        }
        for bad in [
            "", "iamf.000.000.mp4a", "iamf.000.000.mp4a.30.5", "iamf.000.000.mp4a.40.5", "iamf.000.000.000.mp4a.40.2",
            "iamf.256.000.Opus", "iamf.000.256.Opus", "iamf.00.000.ipcm", "iamf.000.00.ipcm", "iamd.000.000.ipcm",
            "ia.000.000.ipcm", "iamfhvc1.000.000.opus",
        ] {
            assert!(!iamf(bad), "{bad}");
        }
    }
}
