| Field | Type | Values | Site sees it | Where | Untra |
|---|---|---|---|---|---|
| `audio.base_latency` | number | at least 0 | yes | AudioContext baseLatency | no: AudioContext is missing |
| `audio.channel_count` | integer | at least 1; at most 32 | yes | AudioContext destination.channelCount | no: AudioContext is missing |
| `audio.max_channel_count` | integer | at least 1; at most 32 | yes | AudioContext destination.maxChannelCount | no: AudioContext is missing |
| `audio.output_latency` | number | at least 0 | yes | AudioContext outputLatency | no: AudioContext is missing |
| `audio.sample_rate` | integer | at least 1; 3000 to 768000 Hz | yes | AudioContext sampleRate | no: AudioContext is missing |
| `connection.downlink_raw_kbps` | integer | at least 0 | yes | navigator.connection.downlink; Downlink | yes |
| `connection.effective_type` | string | `slow-2g`, `2g`, `3g`, `4g` | yes | navigator.connection.effectiveType; ECT | yes |
| `connection.rtt_raw_ms` | integer | at least 0 | yes | navigator.connection.rtt; RTT | yes |
| `connection.save_data` | boolean |  | yes | navigator.connection.saveData; Save-Data | yes |
| `features.battery.charging` | boolean, optional |  | yes | navigator.getBattery charging | no: getBattery is missing |
| `features.battery.charging_time` | number or null, optional | at least 0 | yes | navigator.getBattery chargingTime; null: Infinity | no: getBattery is missing |
| `features.battery.discharging_time` | number or null, optional | at least 0 | yes | navigator.getBattery dischargingTime; null: Infinity | no: getBattery is missing |
| `features.battery.level` | number, optional | at least 0; at most 1 | yes | navigator.getBattery level | no: getBattery is missing |
| `features.bluetooth.availability` | boolean, optional |  | yes | navigator.bluetooth.getAvailability | yes |
| `features.media_queries.color_gamut` | string | `srgb`, `p3`, `rec2020` | yes | matchMedia('(color-gamut)') | yes |
| `features.media_queries.dynamic_range` | string | `standard`, `high` | yes | matchMedia('(dynamic-range)') | yes |
| `features.media_queries.forced_colors` | string | `none`, `active` | yes | matchMedia('(forced-colors)') | yes |
| `features.media_queries.inverted_colors` | string | `none`, `inverted`, null | no | matchMedia('(inverted-colors)') is experimental in Chrome 157 (InvertedColors) |  |
| `features.media_queries.prefers_color_scheme` | string | `light`, `dark` | yes | matchMedia('(prefers-color-scheme)') | yes |
| `features.media_queries.prefers_contrast` | string | `no-preference`, `more`, `less`, `custom` | yes | matchMedia('(prefers-contrast)') | yes |
| `features.media_queries.prefers_reduced_motion` | string | `no-preference`, `reduce` | yes | matchMedia('(prefers-reduced-motion)') | yes |
| `features.media_queries.prefers_reduced_transparency` | string | `no-preference`, `reduce` | yes | matchMedia('(prefers-reduced-transparency)') | yes |
| `features.permissions` | array | each: object, `name`, `state`; a state for every permission | yes | navigator.permissions.query | yes |
| `features.voices` | array, optional | each: object, `lang`, `local_service`, `name` | yes | speechSynthesis.getVoices | no: the page does not read it yet |
| `fonts.antialiasing` | string | `none`, `grayscale`, `subpixel` | indirectly | pixels of canvas text | yes |
| `fonts.default_sizes.fixed` | integer | at least 1 | yes | getComputedStyle().fontSize | yes |
| `fonts.default_sizes.standard` | integer | at least 1 | yes | getComputedStyle().fontSize | yes |
| `fonts.defaults.cursive` | string | not empty | indirectly | generic family: width of text | yes |
| `fonts.defaults.fantasy` | string | not empty | indirectly | generic family: width of text | yes |
| `fonts.defaults.monospace` | string | not empty | indirectly | generic family: width of text | yes |
| `fonts.defaults.sans_serif` | string | not empty | indirectly | generic family: width of text | yes |
| `fonts.defaults.serif` | string | not empty | indirectly | generic family: width of text | yes |
| `fonts.defaults.standard` | string | not empty | indirectly | default font: width of text; getComputedStyle().fontFamily | yes |
| `fonts.defaults.standard_setting` | string, optional | not empty | indirectly | default font: width of text; getComputedStyle().fontFamily | yes |
| `fonts.fallback` | object, optional |  | indirectly | width of text in other scripts | yes |
| `fonts.families` | array | items: at least 1; each: string, not empty | indirectly | width of text; document.fonts.check | yes |
| `fonts.hinting` | string | `none`, `slight`, `medium`, `full` | indirectly | pixels of canvas text | reads by code, not checked on a page |
| `fonts.subpixel_positioning` | boolean |  | indirectly | width of text; pixels of canvas text | yes |
| `fonts.text_contrast` | number, optional | at least 0; at most 1 | indirectly | pixels of canvas text | partly: Windows profile only, a Linux profile does not change; not applied to rotated, skewed or mirrored text, synthetic bold or italic, canvas strokeText, blurred shadows, text above 256 px, embedded bitmap glyphs, web fonts with COLR 1, CBDT, sbix, CFF2 or avar 2; with fonts.antialiasing grayscale it changes canvas text but not page text, with none it changes nothing |
| `fonts.text_gamma` | number, optional | at least 0; below 4 | indirectly | pixels of canvas text | partly: Windows profile only, a Linux profile does not change; not applied to rotated, skewed or mirrored text, synthetic bold or italic, canvas strokeText, blurred shadows, text above 256 px, embedded bitmap glyphs, web fonts with COLR 1, CBDT, sbix, CFF2 or avar 2; with fonts.antialiasing grayscale it changes canvas text but not page text, with none it changes nothing |
| `geolocation.accuracy` | number, optional | at least 0 | yes | GeolocationCoordinates.accuracy, meters | no: the page does not read it yet |
| `geolocation.altitude` | number, optional |  | yes | GeolocationCoordinates.altitude, meters | no: the page does not read it yet |
| `geolocation.altitude_accuracy` | number, optional | at least 0 | yes | GeolocationCoordinates.altitudeAccuracy, meters | no: the page does not read it yet |
| `geolocation.heading` | number, optional | at least 0; below 360 | yes | GeolocationCoordinates.heading, degrees clockwise from north | no: the page does not read it yet |
| `geolocation.latitude` | number, optional | at least -90; at most 90 | yes | GeolocationCoordinates.latitude | no: the page does not read it yet |
| `geolocation.longitude` | number, optional | at least -180; at most 180 | yes | GeolocationCoordinates.longitude | no: the page does not read it yet |
| `geolocation.speed` | number, optional | at least 0 | yes | GeolocationCoordinates.speed, meters per second | no: the page does not read it yet |
| `gpu.drawing_buffer_color_space` | string, optional | `srgb`, `display-p3` | yes | WebGL | no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.extensions` | array, optional | each: string, not empty | yes | WebGL | not what a site sees: set gpu.webgl.extensions and gpu.webgl2.extensions; no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.params` | object, optional | `aliased_line_width_range`, `aliased_point_size_range`, `max_combined_texture_image_units`, `max_cube_map_texture_size`, `max_fragment_uniform_vectors`, `max_renderbuffer_size`, `max_texture_image_units`, `max_texture_size`, `max_varying_vectors`, `max_vertex_attribs`, `max_vertex_texture_image_units`, `max_vertex_uniform_vectors`, `max_viewport_dims` | yes | WebGL | no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.renderer` | string, optional | not empty | yes | WebGL | not what a site sees: set gpu.webgl.params.RENDERER and gpu.webgl2.params.RENDERER; no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.shader_precisions` | object, optional | `fragment`, `vertex` | yes | WebGL | not what a site sees: set gpu.webgl.shader_precisions and gpu.webgl2.shader_precisions; no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.shading_language_version` | string, optional | not empty | yes | WebGL | not what a site sees: set gpu.webgl.params.SHADING_LANGUAGE_VERSION and gpu.webgl2.params.SHADING_LANGUAGE_VERSION; no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.unmasked_renderer` | string, optional | not empty | yes | WebGL getParameter, WEBGL_debug_renderer_info | partly: WebGL 1 works when the profile describes the SwiftShader renderer; with any other GPU getContext('webgl') returns null, and getContext('webgl2') returns null for now |
| `gpu.unmasked_vendor` | string, optional | not empty | yes | WebGL getParameter, WEBGL_debug_renderer_info | partly: WebGL 1 works when the profile describes the SwiftShader renderer; with any other GPU getContext('webgl') returns null, and getContext('webgl2') returns null for now |
| `gpu.vendor` | string, optional | not empty | yes | WebGL | not what a site sees: set gpu.webgl.params.VENDOR and gpu.webgl2.params.VENDOR; no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.version` | string, optional | not empty | yes | WebGL | not what a site sees: set gpu.webgl.params.VERSION and gpu.webgl2.params.VERSION; no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.webgl` | null or object | `context_attributes`, `extensions`, `internalformat_samples`, `params`, `shader_precisions` | yes | getContext('webgl'); null: no WebGL | partly: WebGL 1 works when the profile describes the SwiftShader renderer; with any other GPU getContext('webgl') returns null, and getContext('webgl2') returns null for now |
| `gpu.webgl.context_attributes` | object, optional | `alpha`, `antialias`, `depth`, `desynchronized`, `fail_if_major_performance_caveat`, `power_preference`, `premultiplied_alpha`, `preserve_drawing_buffer`, `stencil`, `xr_compatible` | yes | WebGL getContextAttributes | no: the attributes are those of the request |
| `gpu.webgl.extensions` | array, optional | each: string, not empty | yes | WebGL getSupportedExtensions | partly: WebGL 1 works when the profile describes the SwiftShader renderer; with any other GPU getContext('webgl') returns null, and getContext('webgl2') returns null for now |
| `gpu.webgl.internalformat_samples` | object, optional |  | yes | WebGL 2 getInternalformatParameter(RENDERBUFFER, format, SAMPLES) | no: WebGL 2 does not read it yet; in gpu.webgl it is an error |
| `gpu.webgl.params` | object, optional |  | yes | WebGL getParameter | partly: WebGL 1 works when the profile describes the SwiftShader renderer; with any other GPU getContext('webgl') returns null, and getContext('webgl2') returns null for now |
| `gpu.webgl.shader_precisions` | object, optional | `fragment`, `vertex` | yes | WebGL getShaderPrecisionFormat | partly: WebGL 1 works when the profile describes the SwiftShader renderer; with any other GPU getContext('webgl') returns null, and getContext('webgl2') returns null for now |
| `gpu.webgl2` | null or object | `context_attributes`, `extensions`, `internalformat_samples`, `params`, `shader_precisions` | yes | getContext('webgl2'); null: no WebGL 2 | partly: getContext('webgl2') returns null for now; WebGL 1 needs this snapshot to be present |
| `gpu.webgl2.context_attributes` | object, optional | `alpha`, `antialias`, `depth`, `desynchronized`, `fail_if_major_performance_caveat`, `power_preference`, `premultiplied_alpha`, `preserve_drawing_buffer`, `stencil`, `xr_compatible` | yes | WebGL getContextAttributes | no: the attributes are those of the request |
| `gpu.webgl2.extensions` | array, optional | each: string, not empty | yes | WebGL getSupportedExtensions | partly: WebGL 1 works when the profile describes the SwiftShader renderer; with any other GPU getContext('webgl') returns null, and getContext('webgl2') returns null for now |
| `gpu.webgl2.internalformat_samples` | object, optional |  | yes | WebGL 2 getInternalformatParameter(RENDERBUFFER, format, SAMPLES) | no: WebGL 2 does not read it yet; in gpu.webgl it is an error |
| `gpu.webgl2.params` | object, optional |  | yes | WebGL getParameter | partly: WebGL 1 works when the profile describes the SwiftShader renderer; with any other GPU getContext('webgl') returns null, and getContext('webgl2') returns null for now |
| `gpu.webgl2.shader_precisions` | object, optional | `fragment`, `vertex` | yes | WebGL getShaderPrecisionFormat | partly: WebGL 1 works when the profile describes the SwiftShader renderer; with any other GPU getContext('webgl') returns null, and getContext('webgl2') returns null for now |
| `gpu.webgpu.adapters.compatibility` | null or object, optional | `features`, `info`, `limits`; the full set of limits | yes | navigator.gpu.requestAdapter({featureLevel: 'compatibility'}); null: no adapter | yes |
| `gpu.webgpu.adapters.default` | null or object, optional | `features`, `info`, `limits`; the full set of limits | yes | navigator.gpu.requestAdapter(); null: no adapter | yes |
| `gpu.webgpu.adapters.fallback` | null or object, optional | `features`, `info`, `limits`; the full set of limits | yes | navigator.gpu.requestAdapter({forceFallbackAdapter: true}); null: no adapter | yes |
| `gpu.webgpu.adapters.high_performance` | null or object, optional | `features`, `info`, `limits`; the full set of limits | yes | navigator.gpu.requestAdapter({powerPreference: 'high-performance'}); null: no adapter | yes |
| `gpu.webgpu.adapters.low_power` | null or object, optional | `features`, `info`, `limits`; the full set of limits | yes | navigator.gpu.requestAdapter({powerPreference: 'low-power'}); null: no adapter | yes |
| `gpu.webgpu.preferred_canvas_format` | string, optional | `bgra8unorm`, `rgba8unorm` | yes | navigator.gpu.getPreferredCanvasFormat() | yes |
| `gpu.webgpu.wgsl_language_features` | array, optional | each: string, not empty | yes | navigator.gpu.wgslLanguageFeatures | yes |
| `gpu_class.backend` | string, optional | `cpu`, `graphite` | indirectly | pixels of a canvas | reads by code, not checked on a page |
| `gpu_class.blend_input_unorm8` | boolean, optional |  | indirectly | pixels of a canvas | reads by code, not checked on a page |
| `gpu_class.filter_fraction_8bit` | boolean, optional |  | indirectly | pixels of a canvas | reads by code, not checked on a page |
| `gpu_class.msaa_resolve_half_down` | boolean, optional |  | indirectly | pixels of a canvas | reads by code, not checked on a page |
| `gpu_class.name` | string, optional | `nvidia-graphite`, `amd-graphite`, `nogpu`, `swiftshader` | no | a note |  |
| `gpu_class.readback_rcp_down_1ulp` | boolean, optional |  | indirectly | pixels of a canvas | reads by code, not checked on a page |
| `gpu_class.unorm_write_truncate_12` | boolean, optional |  | indirectly | pixels of a canvas | reads by code, not checked on a page |
| `input.any_hover` | string | `none`, `hover` | yes | matchMedia('(any-hover)') | yes |
| `input.any_pointer` | string | `none`, `coarse`, `fine` | yes | matchMedia('(any-pointer)') | yes |
| `input.double_click_interval_ms` | integer | at least 1 | indirectly | MouseEvent.detail and dblclick of the input tools of `untra mcp`; --human-input keeps the clickCount of the CDP command | reads by code, not checked on a page |
| `input.double_click_radius_px` | integer | at least 1 | indirectly | MouseEvent.detail and dblclick of the input tools of `untra mcp`; --human-input keeps the clickCount of the CDP command | reads by code, not checked on a page |
| `input.hover` | string | `none`, `hover` | yes | matchMedia('(hover)') | yes |
| `input.key_repeat_delay_ms` | integer | at least 1 | indirectly | time between repeated keydown events of a held key | no: no command holds a key down |
| `input.key_repeat_interval_ms` | integer | at least 1 | indirectly | time between repeated keydown events of a held key | no: no command holds a key down |
| `input.keyboard_layout` | string, optional | not empty | yes | navigator.keyboard.getLayoutMap | no: getLayoutMap is missing |
| `input.pointer` | string | `none`, `coarse`, `fine` | yes | matchMedia('(pointer)') | yes |
| `input.pointer_device` | string | `mouse`, `trackpad` | indirectly | rate and path of pointer events of --human-input and of the input tools of `untra mcp` | reads by code, not checked on a page |
| `input.poll_hz` | integer | at least 1 | indirectly | rate and path of pointer events of --human-input and of the input tools of `untra mcp`; below 60 works as 60, above 1000 as 1000 | reads by code, not checked on a page |
| `input.wheel_delta_px` | integer | at least 1 | indirectly | WheelEvent.deltaY of the input tools of `untra mcp`; --human-input keeps the deltaY of the CDP command | reads by code, not checked on a page |
| `locale.calendar` | string | not empty | yes | Intl.DateTimeFormat().resolvedOptions() | no: ICU derives it from locale.ui |
| `locale.languages` | array | items: at least 1; each: string, not empty; BCP 47 tags | yes | navigator.language; navigator.languages; language of form validation messages (Russian or English); choice of fallback fonts; `set` of this field also derives locale.ui (the locale of Intl) and net.accept_language | yes |
| `locale.numbering_system` | string | not empty | yes | Intl.DateTimeFormat().resolvedOptions() | no: ICU derives it from locale.ui |
| `locale.timezone` | string | not empty; a time zone known to ICU | yes | Intl.DateTimeFormat().resolvedOptions().timeZone; Date | yes |
| `locale.ui` | string | not empty; a locale name | yes | resolvedOptions().locale of Intl, its formats, calendar and numbering system; choice of fallback fonts; `set` of this field alone changes Intl, not navigator.languages | yes |
| `media.codecs` | array | each: object, `can_play`, `type` | yes | canPlayType; MediaSource.isTypeSupported | yes |
| `media.devices.audio_inputs` | integer | at least 0 | yes | navigator.mediaDevices.enumerateDevices | yes |
| `media.devices.audio_outputs` | integer | at least 0 | yes | navigator.mediaDevices.enumerateDevices | yes |
| `media.devices.list` | array, optional | each: object, `device_id`, `group_id`, `kind`, `label` | yes | navigator.mediaDevices.enumerateDevices; the ids are hashed | no: enumerateDevices does not read the list |
| `media.devices.salt` | string, optional | not empty | indirectly | navigator.mediaDevices.enumerateDevices: deviceId, groupId | no: enumerateDevices does not read the salt |
| `media.devices.video_inputs` | integer | at least 0 | yes | navigator.mediaDevices.enumerateDevices | yes |
| `media.drm.key_systems` | array | each: string, not empty | yes | navigator.requestMediaKeySystemAccess | no: requestMediaKeySystemAccess is missing |
| `media.drm.widevine` | boolean |  | yes | navigator.requestMediaKeySystemAccess | no: requestMediaKeySystemAccess is missing |
| `media.media_source_refused` | array, optional | each: string, not empty | yes | MediaSource.isTypeSupported | no: the page does not read it yet |
| `media.media_source_types` | array | each: string, not empty | yes | MediaSource.isTypeSupported | reads by code, not checked on a page |
| `meta.browser.brand` | string or null | not empty; characters of an HTTP header | yes | Sec-CH-UA; Sec-CH-UA-Full-Version-List; navigator.userAgentData.brands; userAgentData.getHighEntropyValues (fullVersionList) | yes |
| `meta.chrome_version` | string | the major version is that of the program | yes | Sec-CH-UA; Sec-CH-UA-Full-Version; Sec-CH-UA-Full-Version-List; navigator.userAgentData.brands; userAgentData.getHighEntropyValues (uaFullVersion, fullVersionList) | yes |
| `meta.generator.gpu_model` | string, optional | not empty | no | a note of the generator |  |
| `meta.generator.machine_class` | string, optional | `desktop`, `laptop` | no | a note of the generator |  |
| `meta.generator.seed` | integer, optional | at least 0 | no | a note of the generator |  |
| `meta.generator.unverified` | array, optional | each: string, not empty | no | a note of the generator |  |
| `meta.gpu_custom.based_on` | string, optional | not empty | no | a note of gpu.custom | a note of gpu.custom: set gpu.custom |
| `meta.gpu_custom.chosen` | string, optional | `given`, `nearest` | no | a note of gpu.custom | a note of gpu.custom: set gpu.custom |
| `meta.id` | string | not empty | indirectly | noise of navigator.connection and of the RTT and Downlink headers; pointer path and timing of the input tools of `untra mcp` | reads by code, not checked on a page |
| `meta.machine.cpu_name` | string or null, optional | not empty | no | a note: Chrome shows no CPU model |  |
| `meta.os.arch` | string | `x86_64`, `aarch64` | yes | navigator.platform on Linux; pixels of a canvas | yes |
| `meta.os.family` | string | `linux`, `windows` | yes | navigator.platform; text rendering | yes |
| `meta.os.version` | string | not empty | no | a note |  |
| `meta.revision` | string |  | no | CDP Browser.getVersion |  |
| `meta.source` | string | `reference`, `generator`, `draft` | no | a note |  |
| `meta.v8_version` | string |  | no | CDP Browser.getVersion |  |
| `navigator.app_version` | string or null, optional |  | yes | navigator.appVersion | yes |
| `navigator.cookie_enabled` | boolean |  | yes | navigator.cookieEnabled | yes |
| `navigator.device_memory` | number | above 0 | yes | navigator.deviceMemory; Device-Memory | yes |
| `navigator.do_not_track` | string or null |  | yes | navigator.doNotTrack; DNT | yes |
| `navigator.global_privacy_control` | boolean, optional |  | yes | navigator.globalPrivacyControl; Sec-GPC | reads by code, not checked on a page |
| `navigator.hardware_concurrency` | integer | at least 1; 1 to 256 | yes | navigator.hardwareConcurrency | yes |
| `navigator.js_heap_size_limit` | integer, optional | at least 1 | yes | performance.memory.jsHeapSizeLimit | no: performance.memory is missing |
| `navigator.max_touch_points` | integer | at least 0 | yes | navigator.maxTouchPoints | yes |
| `navigator.mime_types` | array | each: object, `description`, `suffixes`, `type` | yes | navigator.mimeTypes | yes |
| `navigator.pdf_viewer_enabled` | boolean |  | yes | navigator.pdfViewerEnabled | yes |
| `navigator.platform` | string or null, optional |  | yes | navigator.platform | yes |
| `navigator.plugins` | array | each: object, `description`, `filename`, `name` | yes | navigator.plugins | yes |
| `navigator.product_sub` | string | not empty | yes | navigator.productSub | yes |
| `navigator.vendor` | string |  | yes | navigator.vendor | yes |
| `navigator.vendor_sub` | string |  | yes | navigator.vendorSub | yes |
| `navigator.webdriver` | boolean |  | yes | navigator.webdriver | yes |
| `net.accept_language` | string | not empty; ASCII characters of an HTTP header | yes | Accept-Language | yes |
| `net.client_hints.architecture` | string | characters of an HTTP header | yes | Sec-CH-UA-Arch; userAgentData.getHighEntropyValues | yes |
| `net.client_hints.bitness` | string | characters of an HTTP header | yes | Sec-CH-UA-Bitness; userAgentData.getHighEntropyValues | yes |
| `net.client_hints.brands` | array or null, optional | each: object, `brand`, `version`; characters of an HTTP header | yes | Sec-CH-UA; navigator.userAgentData.brands | yes |
| `net.client_hints.full_version` | string or null, optional | characters of an HTTP header | yes | Sec-CH-UA-Full-Version; userAgentData.getHighEntropyValues | yes |
| `net.client_hints.full_version_list` | array or null, optional | each: object, `brand`, `version`; characters of an HTTP header | yes | Sec-CH-UA-Full-Version-List; userAgentData.getHighEntropyValues | yes |
| `net.client_hints.mobile` | boolean |  | yes | Sec-CH-UA-Mobile; userAgentData.mobile | yes |
| `net.client_hints.model` | string | characters of an HTTP header | yes | Sec-CH-UA-Model; userAgentData.getHighEntropyValues | yes |
| `net.client_hints.platform` | string | characters of an HTTP header | yes | Sec-CH-UA-Platform; userAgentData.platform | yes |
| `net.client_hints.platform_version` | string | characters of an HTTP header | yes | Sec-CH-UA-Platform-Version; userAgentData.getHighEntropyValues | yes |
| `net.client_hints.sent` | boolean or null, optional |  | yes | Sec-CH-UA*; navigator.userAgentData | yes |
| `net.client_hints.wow64` | boolean |  | yes | Sec-CH-UA-WoW64; userAgentData.getHighEntropyValues | yes |
| `net.header_order` | array | items: at least 1; each: string, not empty | yes | order of HTTP headers | not configurable yet; reads by code, not checked on a page |
| `net.http2_profile` | string | not empty; that of the Chrome version | yes | HTTP/2 SETTINGS and frames | not configurable: HTTP/2 is that of the Chrome version of the program; reads by code, not checked on a page |
| `net.server_padding` | integer or null | at least 0; at most 65535 | yes | TLS ClientHello | not configurable: it is a part of the TLS ClientHello, which is that of the Chrome version of the program; reads by code, not checked on a page |
| `net.tls_profile` | string | not empty; that of the Chrome version | yes | TLS ClientHello | not configurable: the TLS handshake is that of the Chrome version of the program; reads by code, not checked on a page |
| `net.trust_anchor_ids` | array | each: string; OIDs that fit a ClientHello | yes | TLS ClientHello | not configurable: it is a part of the TLS ClientHello, which is that of the Chrome version of the program; reads by code, not checked on a page |
| `net.user_agent` | string | not empty; ASCII characters of an HTTP header | yes | User-Agent; navigator.userAgent | yes |
| `schema` | integer | 4 | no | format of the file |  |
| `screen.avail_height` | integer | at least 1 | yes | screen.availHeight | yes |
| `screen.avail_left` | integer |  | yes | screen.availLeft | yes |
| `screen.avail_top` | integer |  | yes | screen.availTop | yes |
| `screen.avail_width` | integer | at least 1 | yes | screen.availWidth | yes |
| `screen.color_depth` | integer | at least 1 | yes | screen.colorDepth | yes |
| `screen.device_pixel_ratio` | number | above 0; a finite number | yes | devicePixelRatio | yes |
| `screen.height` | integer | at least 1 | yes | screen.height | yes |
| `screen.orientation.angle` | integer | 0, 90, 180, 270 | yes | screen.orientation.angle | yes |
| `screen.orientation.type` | string | `landscape-primary`, `landscape-secondary`, `portrait-primary`, `portrait-secondary` | yes | screen.orientation.type | yes |
| `screen.refresh_rate` | number or null | above 0; a finite frame period | indirectly | rate of requestAnimationFrame; null: no frames | yes |
| `screen.scrollbar_thickness` | integer | at least 0 | indirectly | innerWidth minus documentElement.clientWidth | yes |
| `screen.width` | integer | at least 1 | yes | screen.width | yes |
| `screen.window.inner_height` | integer | at least 1 | yes | innerHeight | yes |
| `screen.window.inner_width` | integer | at least 1 | yes | innerWidth | yes |
| `screen.window.outer_height` | integer | at least 1 | yes | outerHeight | yes |
| `screen.window.outer_width` | integer | at least 1 | yes | outerWidth | yes |
| `screen.window.screen_x` | integer |  | yes | screenX | yes |
| `screen.window.screen_y` | integer |  | yes | screenY | yes |
| `storage.quota_bytes` | integer | at least 1 | yes | navigator.storage.estimate quota | yes |
| `storage.usage_bytes` | integer | at least 0 | yes | navigator.storage.estimate usage | yes |
| `system_colors.dark.highlight` | string, optional | not empty; a CSS color | yes | getComputedStyle, color Highlight | yes |
| `system_colors.dark.highlight_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color HighlightText | yes |
| `system_colors.light.highlight` | string, optional | not empty; a CSS color | yes | getComputedStyle, color Highlight | yes |
| `system_colors.light.highlight_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color HighlightText | yes |
| `theme_colors.dark.active_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color ActiveText | yes |
| `theme_colors.dark.button_face` | string, optional | not empty; a CSS color | yes | getComputedStyle, color ButtonFace | yes |
| `theme_colors.dark.gray_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color GrayText | yes |
| `theme_colors.dark.link_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color LinkText | yes |
| `theme_colors.dark.visited_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color VisitedText | yes |
| `theme_colors.light.active_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color ActiveText | yes |
| `theme_colors.light.button_face` | string, optional | not empty; a CSS color | yes | getComputedStyle, color ButtonFace | yes |
| `theme_colors.light.gray_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color GrayText | yes |
| `theme_colors.light.link_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color LinkText | yes |
| `theme_colors.light.visited_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color VisitedText | yes |
| `timing.date_now_resolution_ms` | integer | at least 1 | indirectly | step of Date.now | no: the engine has its own constant |
| `timing.performance_now_isolated_resolution_us` | integer | at least 1 | indirectly | step of performance.now | no: the engine has its own constant |
| `timing.performance_now_resolution_us` | integer | at least 1 | indirectly | step of performance.now | no: the engine has its own constant |

A site can see 184 fields. `untra profile set` changes and the engine reads 124 of them, 109 checked on a page.
`navigator.oscpu` is not configurable: Chrome has no such property.
