| Field | Type | Values | Site sees it | Where | Untra |
|---|---|---|---|---|---|
| `audio.base_latency` | number | at least 0 | yes | AudioContext baseLatency | no: AudioContext is missing |
| `audio.channel_count` | integer | at least 1; at most 32 | yes | AudioContext destination.channelCount | no: AudioContext is missing |
| `audio.max_channel_count` | integer | at least 1; at most 32 | yes | AudioContext destination.maxChannelCount | no: AudioContext is missing |
| `audio.output_latency` | number | at least 0 | yes | AudioContext outputLatency | no: AudioContext is missing |
| `audio.sample_rate` | integer | at least 1; 3000 to 768000 Hz | yes | AudioContext sampleRate | no: AudioContext is missing |
| `connection.downlink_raw_kbps` | integer | at least 0 | yes | navigator.connection.downlink; Downlink | reads by code, not checked on a page |
| `connection.effective_type` | string | `slow-2g`, `2g`, `3g`, `4g` | yes | navigator.connection.effectiveType; ECT | reads by code, not checked on a page |
| `connection.rtt_raw_ms` | integer | at least 0 | yes | navigator.connection.rtt; RTT | reads by code, not checked on a page |
| `connection.save_data` | boolean |  | yes | navigator.connection.saveData; Save-Data | reads by code, not checked on a page |
| `features.battery.charging` | boolean, optional |  | yes | navigator.getBattery charging | no: getBattery is missing |
| `features.battery.charging_time` | number or null, optional | at least 0 | yes | navigator.getBattery chargingTime; null: Infinity | no: getBattery is missing |
| `features.battery.discharging_time` | number or null, optional | at least 0 | yes | navigator.getBattery dischargingTime; null: Infinity | no: getBattery is missing |
| `features.battery.level` | number, optional | at least 0; at most 1 | yes | navigator.getBattery level | no: getBattery is missing |
| `features.bluetooth.availability` | boolean, optional |  | yes | navigator.bluetooth.getAvailability | reads by code, not checked on a page |
| `features.media_queries.color_gamut` | string | `srgb`, `p3`, `rec2020` | yes | matchMedia('(color-gamut)') | reads by code, not checked on a page |
| `features.media_queries.dynamic_range` | string | `standard`, `high` | yes | matchMedia('(dynamic-range)') | reads by code, not checked on a page |
| `features.media_queries.forced_colors` | string | `none`, `active` | yes | matchMedia('(forced-colors)') | reads by code, not checked on a page |
| `features.media_queries.inverted_colors` | string | `none`, `inverted`, null | yes | matchMedia('(inverted-colors)') | reads by code, not checked on a page |
| `features.media_queries.prefers_color_scheme` | string | `light`, `dark` | yes | matchMedia('(prefers-color-scheme)') | reads by code, not checked on a page |
| `features.media_queries.prefers_contrast` | string | `no-preference`, `more`, `less`, `custom` | yes | matchMedia('(prefers-contrast)') | reads by code, not checked on a page |
| `features.media_queries.prefers_reduced_motion` | string | `no-preference`, `reduce` | yes | matchMedia('(prefers-reduced-motion)') | reads by code, not checked on a page |
| `features.media_queries.prefers_reduced_transparency` | string | `no-preference`, `reduce` | yes | matchMedia('(prefers-reduced-transparency)') | reads by code, not checked on a page |
| `features.permissions` | array | each: object, `name`, `state`; a state for every permission | yes | navigator.permissions.query | reads by code, not checked on a page |
| `fonts.antialiasing` | string | `none`, `grayscale`, `subpixel` | indirectly | pixels of canvas text | reads by code, not checked on a page |
| `fonts.default_sizes.fixed` | integer | at least 1 | yes | getComputedStyle().fontSize | reads by code, not checked on a page |
| `fonts.default_sizes.standard` | integer | at least 1 | yes | getComputedStyle().fontSize | reads by code, not checked on a page |
| `fonts.defaults.cursive` | string | not empty | indirectly | generic family: width of text | reads by code, not checked on a page |
| `fonts.defaults.fantasy` | string | not empty | indirectly | generic family: width of text | reads by code, not checked on a page |
| `fonts.defaults.monospace` | string | not empty | indirectly | generic family: width of text | reads by code, not checked on a page |
| `fonts.defaults.sans_serif` | string | not empty | indirectly | generic family: width of text | reads by code, not checked on a page |
| `fonts.defaults.serif` | string | not empty | indirectly | generic family: width of text | reads by code, not checked on a page |
| `fonts.defaults.standard` | string | not empty | indirectly | default font: width of text; getComputedStyle().fontFamily | reads by code, not checked on a page |
| `fonts.defaults.standard_setting` | string, optional | not empty | indirectly | default font: width of text; getComputedStyle().fontFamily | reads by code, not checked on a page |
| `fonts.fallback` | object, optional |  | indirectly | width of text in other scripts | reads by code, not checked on a page |
| `fonts.families` | array | items: at least 1; each: string, not empty | indirectly | width of text; document.fonts.check | reads by code, not checked on a page |
| `fonts.hinting` | string | `none`, `slight`, `medium`, `full` | indirectly | pixels of canvas text | reads by code, not checked on a page |
| `fonts.subpixel_positioning` | boolean |  | indirectly | width of text; pixels of canvas text | reads by code, not checked on a page |
| `gpu.drawing_buffer_color_space` | string, optional | `srgb`, `display-p3` | yes | WebGL | no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.extensions` | array, optional | each: string, not empty | yes | WebGL | not what a site sees: set gpu.webgl.extensions and gpu.webgl2.extensions; no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.params` | object, optional | `aliased_line_width_range`, `aliased_point_size_range`, `max_combined_texture_image_units`, `max_cube_map_texture_size`, `max_fragment_uniform_vectors`, `max_renderbuffer_size`, `max_texture_image_units`, `max_texture_size`, `max_varying_vectors`, `max_vertex_attribs`, `max_vertex_texture_image_units`, `max_vertex_uniform_vectors`, `max_viewport_dims` | yes | WebGL | no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.renderer` | string, optional | not empty | yes | WebGL | not what a site sees: set gpu.webgl.params.RENDERER and gpu.webgl2.params.RENDERER; no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.shader_precisions` | object, optional | `fragment`, `vertex` | yes | WebGL | not what a site sees: set gpu.webgl.shader_precisions and gpu.webgl2.shader_precisions; no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.shading_language_version` | string, optional | not empty | yes | WebGL | not what a site sees: set gpu.webgl.params.SHADING_LANGUAGE_VERSION and gpu.webgl2.params.SHADING_LANGUAGE_VERSION; no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.unmasked_renderer` | string, optional | not empty | yes | WebGL getParameter, WEBGL_debug_renderer_info | partly: WebGL works only with the SwiftShader renderer, other GPUs wait for an ADR |
| `gpu.unmasked_vendor` | string, optional | not empty | yes | WebGL getParameter, WEBGL_debug_renderer_info | partly: WebGL works only with the SwiftShader renderer, other GPUs wait for an ADR |
| `gpu.vendor` | string, optional | not empty | yes | WebGL | not what a site sees: set gpu.webgl.params.VENDOR and gpu.webgl2.params.VENDOR; no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.version` | string, optional | not empty | yes | WebGL | not what a site sees: set gpu.webgl.params.VERSION and gpu.webgl2.params.VERSION; no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.webgl` | null or object | `context_attributes`, `extensions`, `params`, `shader_precisions` | yes | getContext('webgl'); null: no WebGL | partly: WebGL works only with the SwiftShader renderer, other GPUs wait for an ADR |
| `gpu.webgl.context_attributes` | object, optional | `alpha`, `antialias`, `depth`, `desynchronized`, `fail_if_major_performance_caveat`, `power_preference`, `premultiplied_alpha`, `preserve_drawing_buffer`, `stencil`, `xr_compatible` | yes | WebGL getContextAttributes | no: the attributes are those of the request |
| `gpu.webgl.extensions` | array, optional | each: string, not empty | yes | WebGL getSupportedExtensions | partly: WebGL works only with the SwiftShader renderer, other GPUs wait for an ADR |
| `gpu.webgl.params` | object, optional |  | yes | WebGL getParameter | partly: WebGL works only with the SwiftShader renderer, other GPUs wait for an ADR |
| `gpu.webgl.shader_precisions` | object, optional | `fragment`, `vertex` | yes | WebGL getShaderPrecisionFormat | partly: WebGL works only with the SwiftShader renderer, other GPUs wait for an ADR |
| `gpu.webgl2` | null or object | `context_attributes`, `extensions`, `params`, `shader_precisions` | yes | getContext('webgl2'); null: no WebGL 2 | partly: WebGL works only with the SwiftShader renderer, other GPUs wait for an ADR |
| `gpu.webgl2.context_attributes` | object, optional | `alpha`, `antialias`, `depth`, `desynchronized`, `fail_if_major_performance_caveat`, `power_preference`, `premultiplied_alpha`, `preserve_drawing_buffer`, `stencil`, `xr_compatible` | yes | WebGL getContextAttributes | no: the attributes are those of the request |
| `gpu.webgl2.extensions` | array, optional | each: string, not empty | yes | WebGL getSupportedExtensions | partly: WebGL works only with the SwiftShader renderer, other GPUs wait for an ADR |
| `gpu.webgl2.params` | object, optional |  | yes | WebGL getParameter | partly: WebGL works only with the SwiftShader renderer, other GPUs wait for an ADR |
| `gpu.webgl2.shader_precisions` | object, optional | `fragment`, `vertex` | yes | WebGL getShaderPrecisionFormat | partly: WebGL works only with the SwiftShader renderer, other GPUs wait for an ADR |
| `gpu.webgpu.adapters.compatibility` | null or object, optional | `features`, `info`, `limits`; the full set of limits | yes | navigator.gpu.requestAdapter({featureLevel: 'compatibility'}); null: no adapter | reads by code, not checked on a page |
| `gpu.webgpu.adapters.default` | null or object, optional | `features`, `info`, `limits`; the full set of limits | yes | navigator.gpu.requestAdapter(); null: no adapter | reads by code, not checked on a page |
| `gpu.webgpu.adapters.fallback` | null or object, optional | `features`, `info`, `limits`; the full set of limits | yes | navigator.gpu.requestAdapter({forceFallbackAdapter: true}); null: no adapter | reads by code, not checked on a page |
| `gpu.webgpu.adapters.high_performance` | null or object, optional | `features`, `info`, `limits`; the full set of limits | yes | navigator.gpu.requestAdapter({powerPreference: 'high-performance'}); null: no adapter | reads by code, not checked on a page |
| `gpu.webgpu.adapters.low_power` | null or object, optional | `features`, `info`, `limits`; the full set of limits | yes | navigator.gpu.requestAdapter({powerPreference: 'low-power'}); null: no adapter | reads by code, not checked on a page |
| `gpu.webgpu.preferred_canvas_format` | string, optional | `bgra8unorm`, `rgba8unorm` | yes | navigator.gpu.getPreferredCanvasFormat() | reads by code, not checked on a page |
| `gpu.webgpu.wgsl_language_features` | array, optional | each: string, not empty | yes | navigator.gpu.wgslLanguageFeatures | reads by code, not checked on a page |
| `gpu_class.backend` | string, optional | `cpu`, `graphite` | indirectly | pixels of a canvas | reads by code, not checked on a page |
| `gpu_class.blend_input_unorm8` | boolean, optional |  | indirectly | pixels of a canvas | reads by code, not checked on a page |
| `gpu_class.filter_fraction_8bit` | boolean, optional |  | indirectly | pixels of a canvas | reads by code, not checked on a page |
| `gpu_class.msaa_resolve_half_down` | boolean, optional |  | indirectly | pixels of a canvas | reads by code, not checked on a page |
| `gpu_class.name` | string, optional | `nvidia-graphite`, `amd-graphite`, `nogpu` | no | a note |  |
| `gpu_class.readback_rcp_down_1ulp` | boolean, optional |  | indirectly | pixels of a canvas | reads by code, not checked on a page |
| `gpu_class.unorm_write_truncate_12` | boolean, optional |  | indirectly | pixels of a canvas | reads by code, not checked on a page |
| `input.any_hover` | string | `none`, `hover` | yes | matchMedia('(any-hover)') | reads by code, not checked on a page |
| `input.any_pointer` | string | `none`, `coarse`, `fine` | yes | matchMedia('(any-pointer)') | reads by code, not checked on a page |
| `input.double_click_interval_ms` | integer | at least 1 | indirectly | MouseEvent.detail and dblclick of the input tools of `untra mcp`; --human-input keeps the clickCount of the CDP command | reads by code, not checked on a page |
| `input.double_click_radius_px` | integer | at least 1 | indirectly | MouseEvent.detail and dblclick of the input tools of `untra mcp`; --human-input keeps the clickCount of the CDP command | reads by code, not checked on a page |
| `input.hover` | string | `none`, `hover` | yes | matchMedia('(hover)') | reads by code, not checked on a page |
| `input.key_repeat_delay_ms` | integer | at least 1 | indirectly | time between repeated keydown events of a held key | no: no command holds a key down |
| `input.key_repeat_interval_ms` | integer | at least 1 | indirectly | time between repeated keydown events of a held key | no: no command holds a key down |
| `input.keyboard_layout` | string, optional | not empty | yes | navigator.keyboard.getLayoutMap | no: getLayoutMap is missing |
| `input.pointer` | string | `none`, `coarse`, `fine` | yes | matchMedia('(pointer)') | reads by code, not checked on a page |
| `input.pointer_device` | string | `mouse`, `trackpad` | indirectly | rate and path of pointer events of --human-input and of the input tools of `untra mcp` | reads by code, not checked on a page |
| `input.poll_hz` | integer | at least 1 | indirectly | rate and path of pointer events of --human-input and of the input tools of `untra mcp`; below 60 works as 60, above 1000 as 1000 | reads by code, not checked on a page |
| `input.wheel_delta_px` | integer | at least 1 | indirectly | WheelEvent.deltaY of the input tools of `untra mcp`; --human-input keeps the deltaY of the CDP command | reads by code, not checked on a page |
| `locale.calendar` | string | not empty | yes | Intl.DateTimeFormat().resolvedOptions() | no: ICU derives it from locale.ui |
| `locale.languages` | array | items: at least 1; each: string, not empty; BCP 47 tags | yes | navigator.language; navigator.languages; language of form validation messages (Russian or English); choice of fallback fonts; `set` of this field also derives locale.ui (the locale of Intl) and net.accept_language | reads by code, not checked on a page |
| `locale.numbering_system` | string | not empty | yes | Intl.DateTimeFormat().resolvedOptions() | no: ICU derives it from locale.ui |
| `locale.timezone` | string | not empty; a time zone known to ICU | yes | Intl.DateTimeFormat().resolvedOptions().timeZone; Date | reads by code, not checked on a page |
| `locale.ui` | string | not empty; a locale name | yes | resolvedOptions().locale of Intl, its formats, calendar and numbering system; choice of fallback fonts; `set` of this field alone changes Intl, not navigator.languages | reads by code, not checked on a page |
| `media.codecs` | array | each: object, `can_play`, `type` | yes | canPlayType; MediaSource.isTypeSupported | reads by code, not checked on a page |
| `media.devices.audio_inputs` | integer | at least 0 | yes | navigator.mediaDevices.enumerateDevices | no: enumerateDevices is missing |
| `media.devices.audio_outputs` | integer | at least 0 | yes | navigator.mediaDevices.enumerateDevices | no: enumerateDevices is missing |
| `media.devices.video_inputs` | integer | at least 0 | yes | navigator.mediaDevices.enumerateDevices | no: enumerateDevices is missing |
| `media.drm.key_systems` | array | each: string, not empty | yes | navigator.requestMediaKeySystemAccess | no: requestMediaKeySystemAccess is missing |
| `media.drm.widevine` | boolean |  | yes | navigator.requestMediaKeySystemAccess | no: requestMediaKeySystemAccess is missing |
| `media.media_source_types` | array | each: string, not empty | yes | MediaSource.isTypeSupported | reads by code, not checked on a page |
| `meta.browser.brand` | string or null | not empty; characters of an HTTP header | yes | Sec-CH-UA; navigator.userAgentData.brands | reads by code, not checked on a page |
| `meta.chrome_version` | string | the major version is that of the program | yes | Sec-CH-UA; navigator.userAgentData.brands | reads by code, not checked on a page |
| `meta.generator.gpu_model` | string, optional | not empty | no | a note of the generator |  |
| `meta.generator.machine_class` | string, optional | `desktop`, `laptop` | no | a note of the generator |  |
| `meta.generator.seed` | integer, optional | at least 0 | no | a note of the generator |  |
| `meta.generator.unverified` | array, optional | each: string, not empty | no | a note of the generator |  |
| `meta.id` | string | not empty | indirectly | noise of navigator.connection and of the RTT and Downlink headers; pointer path and timing of the input tools of `untra mcp` | reads by code, not checked on a page |
| `meta.machine.cpu_name` | string or null, optional | not empty | no | a note: Chrome shows no CPU model |  |
| `meta.os.arch` | string | `x86_64`, `aarch64` | yes | navigator.platform on Linux; pixels of a canvas | reads by code, not checked on a page |
| `meta.os.family` | string | `linux`, `windows` | yes | navigator.platform; text rendering | reads by code, not checked on a page |
| `meta.os.version` | string | not empty | no | a note |  |
| `meta.revision` | string |  | no | CDP Browser.getVersion |  |
| `meta.source` | string | `reference`, `generator`, `draft` | no | a note |  |
| `meta.v8_version` | string |  | no | CDP Browser.getVersion |  |
| `navigator.cookie_enabled` | boolean |  | yes | navigator.cookieEnabled | reads by code, not checked on a page |
| `navigator.device_memory` | number | above 0 | yes | navigator.deviceMemory; Device-Memory | reads by code, not checked on a page |
| `navigator.do_not_track` | string or null |  | yes | navigator.doNotTrack | reads by code, not checked on a page |
| `navigator.hardware_concurrency` | integer | at least 1; 1 to 256 | yes | navigator.hardwareConcurrency | reads by code, not checked on a page |
| `navigator.js_heap_size_limit` | integer, optional | at least 1 | yes | performance.memory.jsHeapSizeLimit | no: performance.memory is missing |
| `navigator.max_touch_points` | integer | at least 0 | yes | navigator.maxTouchPoints | reads by code, not checked on a page |
| `navigator.mime_types` | array | each: object, `description`, `suffixes`, `type` | yes | navigator.mimeTypes | reads by code, not checked on a page |
| `navigator.pdf_viewer_enabled` | boolean |  | yes | navigator.pdfViewerEnabled | reads by code, not checked on a page |
| `navigator.plugins` | array | each: object, `description`, `filename`, `name` | yes | navigator.plugins | reads by code, not checked on a page |
| `navigator.product_sub` | string | not empty | yes | navigator.productSub | reads by code, not checked on a page |
| `navigator.vendor` | string | not empty | yes | navigator.vendor | reads by code, not checked on a page |
| `navigator.vendor_sub` | string |  | yes | navigator.vendorSub | reads by code, not checked on a page |
| `navigator.webdriver` | boolean |  | yes | navigator.webdriver | reads by code, not checked on a page |
| `net.accept_language` | string | not empty; ASCII characters of an HTTP header | yes | Accept-Language | reads by code, not checked on a page |
| `net.client_hints.architecture` | string | not empty; characters of an HTTP header | yes | Sec-CH-UA-Arch; userAgentData.getHighEntropyValues | reads by code, not checked on a page |
| `net.client_hints.bitness` | string | `32`, `64`; characters of an HTTP header | yes | Sec-CH-UA-Bitness; userAgentData.getHighEntropyValues | reads by code, not checked on a page |
| `net.client_hints.mobile` | boolean |  | yes | Sec-CH-UA-Mobile; userAgentData.mobile | reads by code, not checked on a page |
| `net.client_hints.model` | string | characters of an HTTP header | yes | Sec-CH-UA-Model; userAgentData.getHighEntropyValues | reads by code, not checked on a page |
| `net.client_hints.platform` | string | not empty; characters of an HTTP header | yes | Sec-CH-UA-Platform; userAgentData.platform | reads by code, not checked on a page |
| `net.client_hints.platform_version` | string | characters of an HTTP header | yes | Sec-CH-UA-Platform-Version; userAgentData.getHighEntropyValues | reads by code, not checked on a page |
| `net.client_hints.wow64` | boolean |  | yes | Sec-CH-UA-WoW64; userAgentData.getHighEntropyValues | reads by code, not checked on a page |
| `net.header_order` | array | items: at least 1; each: string, not empty | yes | order of HTTP headers | not configurable yet; reads by code, not checked on a page |
| `net.http2_profile` | string | not empty; that of the Chrome version | yes | HTTP/2 SETTINGS and frames | not configurable: HTTP/2 is that of the Chrome version of the program; reads by code, not checked on a page |
| `net.server_padding` | integer or null | at least 0; at most 65535 | yes | TLS ClientHello | not configurable: it is a part of the TLS ClientHello, which is that of the Chrome version of the program; reads by code, not checked on a page |
| `net.tls_profile` | string | not empty; that of the Chrome version | yes | TLS ClientHello | not configurable: the TLS handshake is that of the Chrome version of the program; reads by code, not checked on a page |
| `net.trust_anchor_ids` | array | each: string; OIDs that fit a ClientHello | yes | TLS ClientHello | not configurable: it is a part of the TLS ClientHello, which is that of the Chrome version of the program; reads by code, not checked on a page |
| `net.user_agent` | string | not empty; ASCII characters of an HTTP header | yes | User-Agent; navigator.userAgent | reads by code, not checked on a page |
| `schema` | integer | 4 | no | format of the file |  |
| `screen.avail_height` | integer | at least 1 | yes | screen.availHeight | reads by code, not checked on a page |
| `screen.avail_left` | integer |  | yes | screen.availLeft | reads by code, not checked on a page |
| `screen.avail_top` | integer |  | yes | screen.availTop | reads by code, not checked on a page |
| `screen.avail_width` | integer | at least 1 | yes | screen.availWidth | reads by code, not checked on a page |
| `screen.color_depth` | integer | at least 1 | yes | screen.colorDepth | reads by code, not checked on a page |
| `screen.device_pixel_ratio` | number | above 0; a finite number | yes | devicePixelRatio | reads by code, not checked on a page |
| `screen.height` | integer | at least 1 | yes | screen.height | reads by code, not checked on a page |
| `screen.orientation.angle` | integer | 0, 90, 180, 270 | yes | screen.orientation.angle | reads by code, not checked on a page |
| `screen.orientation.type` | string | `landscape-primary`, `landscape-secondary`, `portrait-primary`, `portrait-secondary` | yes | screen.orientation.type | reads by code, not checked on a page |
| `screen.refresh_rate` | number or null | above 0; a finite frame period | indirectly | rate of requestAnimationFrame; null: no frames | reads by code, not checked on a page |
| `screen.scrollbar_thickness` | integer | at least 0 | indirectly | innerWidth minus documentElement.clientWidth | reads by code, not checked on a page |
| `screen.width` | integer | at least 1 | yes | screen.width | reads by code, not checked on a page |
| `screen.window.inner_height` | integer | at least 1 | yes | innerHeight | reads by code, not checked on a page |
| `screen.window.inner_width` | integer | at least 1 | yes | innerWidth | reads by code, not checked on a page |
| `screen.window.outer_height` | integer | at least 1 | yes | outerHeight | reads by code, not checked on a page |
| `screen.window.outer_width` | integer | at least 1 | yes | outerWidth | reads by code, not checked on a page |
| `screen.window.screen_x` | integer |  | yes | screenX | reads by code, not checked on a page |
| `screen.window.screen_y` | integer |  | yes | screenY | reads by code, not checked on a page |
| `storage.quota_bytes` | integer | at least 1 | yes | navigator.storage.estimate quota | reads by code, not checked on a page |
| `storage.usage_bytes` | integer | at least 0 | yes | navigator.storage.estimate usage | reads by code, not checked on a page |
| `system_colors.dark.highlight` | string, optional | not empty; a CSS color | yes | getComputedStyle, color Highlight | reads by code, not checked on a page |
| `system_colors.dark.highlight_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color HighlightText | reads by code, not checked on a page |
| `system_colors.light.highlight` | string, optional | not empty; a CSS color | yes | getComputedStyle, color Highlight | reads by code, not checked on a page |
| `system_colors.light.highlight_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color HighlightText | reads by code, not checked on a page |
| `theme_colors.dark.active_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color ActiveText | reads by code, not checked on a page |
| `theme_colors.dark.button_face` | string, optional | not empty; a CSS color | yes | getComputedStyle, color ButtonFace | reads by code, not checked on a page |
| `theme_colors.dark.gray_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color GrayText | reads by code, not checked on a page |
| `theme_colors.dark.link_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color LinkText | reads by code, not checked on a page |
| `theme_colors.dark.visited_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color VisitedText | reads by code, not checked on a page |
| `theme_colors.light.active_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color ActiveText | reads by code, not checked on a page |
| `theme_colors.light.button_face` | string, optional | not empty; a CSS color | yes | getComputedStyle, color ButtonFace | reads by code, not checked on a page |
| `theme_colors.light.gray_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color GrayText | reads by code, not checked on a page |
| `theme_colors.light.link_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color LinkText | reads by code, not checked on a page |
| `theme_colors.light.visited_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color VisitedText | reads by code, not checked on a page |
| `timing.date_now_resolution_ms` | integer | at least 1 | indirectly | step of Date.now | no: the engine has its own constant |
| `timing.performance_now_isolated_resolution_us` | integer | at least 1 | indirectly | step of performance.now | no: the engine has its own constant |
| `timing.performance_now_resolution_us` | integer | at least 1 | indirectly | step of performance.now | no: the engine has its own constant |

A site can see 163 fields. `untra profile set` changes and the engine reads 115 of them, 0 checked on a page.
