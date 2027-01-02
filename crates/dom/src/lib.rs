//! untra-dom: дерево DOM в куче cppgc (ADR 001 п. 4) и реализация
//! трейтов, сгенерированных `untra-bindings`.
#![forbid(unsafe_code)]

mod abort;
mod activation;
mod address;
mod animation;
mod animations;
mod attr_elements;
mod attr_list;
mod backdrop;
mod bar_prop;
mod base_element;
mod battery;
mod size_container;
mod small_members;
mod bitmap;
mod canvas;
mod webgl;
mod webaudio;
mod beacon;
pub mod client_hints_delegate;
mod collections;
mod compression;
mod text_streams;
mod console_source;
mod cookie_store;
mod cookies;
mod custom_elements;
mod crypto;
mod csp;
mod csp_violation;
mod css_content;
mod css_namespace;
mod cssom;
mod cssom_sheets;
mod dataset;
mod date_edit;
mod document;
mod element;
mod agent;
mod emulation;
mod event_path;
mod event_target;
mod events;
pub mod flat_tree;
mod focus;
mod forms;
mod keyboard;
mod frame_geometry;
mod frame_view;
mod frames;
mod dom_matrix;
mod geolocation;
mod geometry;
mod handlers;
mod exception;
mod event_source;
mod event_source_parser;
mod data_transfer;
mod download;
mod file_list;
mod file_reader;
pub(crate) mod idb;
mod history;
mod idle;
mod hints;
mod html_dialog;
mod html_element;
mod hyperlink;
mod icon_links;
mod id_map;
mod image_order;
mod internals;
mod image_size;
mod paint_images;
mod style_image;
mod inflight;
pub mod inspector;
mod global;
mod subtle;
mod inner_text;
mod worker;
mod location;
mod color_scheme;
mod link_colors;
mod match_media;
mod media;
mod media_devices;
mod media_source;
mod memory_info;
mod modulepreload;
mod messaging;
mod microtask;
mod broadcast_channel;
mod mime;
mod mouse_select;
mod navigation;
mod navigator;
mod device_access;
mod webgpu;
mod webgpu_canvas;
mod clipboard;
mod permission_overrides;
mod permissions;
mod storage_manager;
mod storage_access;
mod service_worker;
mod cache_storage;
mod video_quality;
mod navigator_modules;
mod network_information;
mod mutation;
mod intersection_observer;
mod lazy_load;
mod refresh;
mod resize_observer;
mod subresources;
mod svg_element;
mod submission;
mod table;
mod named_access;
mod node;
mod offscreen_canvas;
mod pointer;
mod touch;
mod node_geometry;
mod node_offsets;
mod parser;
mod pi;
mod render_blocking;
mod navigation_timing;
mod chrome_obj;
mod performance;
mod performance_observer;
mod permissions_policy;
mod feature_policy;
mod wtf_hash;
mod plugins;
mod screen;
mod script;
mod selectors;
mod shadow;
mod sheets;
mod slots;
mod font_face;
mod font_face_set;
mod fonts;
mod string_list;
mod style;
mod template;
mod text_edit;
mod text_track;
mod vtt;
mod range;
mod range_input;
mod radio_group;
mod undo;
mod clipboard_commands;
mod rich_edit;
mod readable;
mod print;
mod screenshot;
mod rendering;
mod scheduler;
mod selection;
mod select_type;
mod traverse;
mod view_transition;
mod top_navigation;
mod dialog;
mod popover;
mod top_layer;
mod tree;
mod trusted_types;
mod typed_om;
mod validity;
mod viewport;
mod crash_report;
mod style_media;
mod ui_events;
mod user_activation;
mod window;
mod window_features;
mod user_state;
mod watch;
mod xml;
mod xml_name;
mod xml_parse;
mod webrtc;
mod websocket;
mod xhr;
mod xpath;

pub use untra_gfx::{fonts_dir, set_fonts_dir, set_raster_arch};
pub use permission_overrides::{PermissionOverride, PermissionOverrides, permission_overrides_changed, set_permission_overrides};
pub use agent::{agent, set_agent};
pub use emulation::{Emulation, MediaOverrides, scripting_enabled, set_emulation, touch_detection};
pub use geolocation::{GeolocationFix, GeolocationOverride, set_geolocation_override};
pub use webgl::{WebglReduced, set_angle_dir, webgl_contexts_for_testing, webgl_reduced};
pub use mutation::{MutationObserver, MutationRecord};
pub use idle::IdleDeadline;
pub use intersection_observer::{IntersectionObserver, IntersectionObserverEntry, intersection_count_for_testing, intersection_style_reads_for_testing};
pub use resize_observer::{ResizeObserver, ResizeObserverEntry, ResizeObserverSize};
pub use navigation_timing::{
    CacheState, NavigationInfo, NavigationType, NotRestoredReasons, PerformanceNavigation, PerformanceTiming, ResourceInfo,
    ServerTiming, TimingConfidence, add_resource_timing, set_navigation_info,
};
pub use chrome_obj::{Csi, LoadTimes, chrome_csi, chrome_load_times};
pub use view_transition::{ViewTransition, ViewTransitionTypeSet};
pub use permissions_policy::set_permissions_policy;
pub use range::Range;
pub use rendering::update_the_rendering;
pub use print::{PrintError, PrintParams, PrintScript, print_to_pdf};
pub use watch::{TypingField, TypingTarget, document_loading, has_viewer_for_testing, picture_version, set_viewer, typing_target};
pub use screenshot::{CaptureLayout, CapturedFrame, ClipRect, FrameShots, MAX_JPEG_QUALITY, Rgba, ScreenshotError, ScreenshotFormat, ScreenshotImage, ScreenshotParams, capture_counts_for_testing, capture_frame, capture_screenshot, capture_screenshot_pixels};
pub use selection::Selection;
pub use css_content::{ContentOf, css_content_text};
pub use attr_list::{ClassMatchCounts, class_match_counts_for_testing};
pub use cssom_sheets::cssom_rule_work_for_testing;
pub use sheets::sheet_parse_count_for_testing;
#[cfg(debug_assertions)]
pub use paint_images::panic_in_viewed_image_for_testing;
#[cfg(feature = "testing")]
pub use style::{layout_profile_for_testing, refuse_repaint_for_testing};
#[cfg(feature = "testing")]
pub use webgl::{allow_webgl2_for_testing, fail_webgl_allocation_for_testing};
pub use forms::uses_menu_list as select_uses_menu_list;
pub use select_type::popup_selection as select_popup_selection;
pub use size_container::size_container_check_count_for_testing;
pub use frame_view::sheet_scan_count_for_testing;
pub use style::{ComputedStyleView, animation_visit_count_for_testing, check_user_agent_sheet, computed_style, computed_style_by_id, font_key_count_for_testing, layout_count_for_testing, layout_pass_count_for_testing, partial_layout_count_for_testing, style_invalidation_count_for_testing, style_point_update_count_for_testing, style_rebuild_count_for_testing, style_recalc_count_for_testing};
pub use readable::{rendered_size, unseen};
pub use fonts::{faces_for_testing, segmented_count_for_testing};
pub use xml::{DomParser, XmlParser, XmlSerializer, parse_xml_document};
pub use traverse::{NodeIterator, TreeWalker};
pub use collections::{collection_steps_for_testing, CollSlot, ListSlot, DomImplementation, DomTokenList, HtmlCollection, NamedNodeMap, NodeList};
pub use abort::{AbortController, AbortSignal, StreamSignals};
pub use cookies::{CookieChange, CookieChangeCause, CookieStore, ScriptCookie, ScriptCookies, ScriptSameSite, ScriptSetCookie};
pub use exception::DomException;
pub use events::{ErrorReport, Event, EventKind, node_has_listener, report_error, report_rejection};
pub use base_element::base_walk_count_for_testing;
pub use collections::{form_name_steps_for_testing, form_walks_for_testing};
pub use id_map::id_steps_for_testing;
pub use mutation::observer_slot_visits_for_testing;
pub use named_access::named_walk_count_for_testing;
pub use node::{DocType, Node, NodeKind, TreeBump, tree_bumps_for_testing};
pub use modulepreload::{ModulePreload, ModulePreloadAs, PendingModulePreload};
pub use parser::{HtmlParser, ParseState, Preload, ScriptHost, SubPreload, ignore_destructive_writes, preload_scan};
pub use subresources::{
    CrossOrigin, Delivery, Fetch, ResourceHost, Subresource, claim_subresource, cross_origin, data_url, release_subresources,
    set_resource_host, subresource_done,
};
pub use address::is_potentially_trustworthy;
pub use text_track::{TrackLoad, track_denied, track_done};
pub use console_source::ConsoleSource;
pub use refresh::handle_http_refresh_header;
pub use csp::{
    BrowserConsole, Check, CspList, Directive, LinkAttrs, Violation, current_policies as current_csp, element_nonce,
    policies as csp_policies, browser_message, set_csp_console, set_csp_headers, take_link_attrs,
};
pub use location::Location;
pub use media::{MediaError, MediaLoad, MediaResponse, media_done};
pub use media_source::{MediaSource, SourceBuffer, SourceBufferList, TimeRanges};
pub use messaging::{MessageChannel, MessagePort, PostedMessage};
pub use navigator::{Navigator, NavigatorUaData};
pub use user_activation::UserActivation;
pub use plugins::{MimeType, MimeTypeArray, Plugin, PluginArray};
pub use string_list::DomStringList;
pub use screen::{Screen, ScreenKind};
pub use data_transfer::{
    DataTransfer, DataTransferAccess, DataTransferEntry, DataTransferItem, DataTransferItemList, DataTransferKind,
};
pub use download::{DownloadHost, DownloadRequest, frame_downloads_sandboxed, set_download_host, warn_sandboxed_download};
pub use file_list::{FileChooserHost, FileChooserReply, FileList, set_file_chooser_host, set_files_from_paths};
pub use dialog::{DialogHost, DialogKind, DialogReply, DialogRequest, set_dialog_host};
pub use top_navigation::{
    InitiatorKind, NavigationHandling, NavigationInitiator, NavigationTarget, NewWindowDisposition, TopNavigation,
    TopNavigationHost, set_top_navigation_host,
};
pub use window::{Window, window_frames_for_testing};
pub use frame_geometry::{box_model, content_quads};
pub use node_geometry::{GeometryError, NodeBoxModel, NodeDescription, NodeRect, Quad, describe_node, node_windows, scroll_into_view_if_needed, scroll_window_to};
pub use keyboard::{KeyAction, KeyInput, dispatch_key, insert_text};
pub use pointer::{MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT, MouseAction, MouseButton, MouseInput, WheelInput, dispatch_mouse, dispatch_wheel, hit_test, viewport_size, wheel_heard};
pub use worker::{
    FromWorker, Worker, WorkerError, WorkerHost, WorkerInit, WorkerLink, WorkerLocation, WorkerScope, WorkerScripts,
    WorkerStart, set_worker_host,
};
pub use frames::{
    FormPost, FrameCommit, FrameHost, FrameRequest, FrameTarget, abort_frame_navigation, cancel_frame_parsing,
    commit_frame_document, frame_script_url_done, set_frame_host, unload_top_document,
};
pub use bar_prop::BarProp;
pub use small_members::Scheduling;
pub use feature_policy::FeaturePolicy;
pub use crypto::Crypto;
pub use history::{History, history_entries};
pub use icon_links::{IconKind, IconLink, icon_urls, link_manifest};
pub use performance::{Performance, PerformanceEntry};
pub use performance_observer::{PerformanceObserver, PerformanceObserverEntryList};
pub use validity::ValidityState;
pub use internals::{CustomStateSet, ElementInternals};
pub use geometry::{DomRect, DomRectList};
pub use touch::{Touch, TouchAction, TouchInput, TouchList, TouchPoint, dispatch_touch};
pub use viewport::VisualViewport;
pub use crash_report::CrashReportContext;
pub use style_media::StyleMedia;
pub use match_media::MediaQueryList;
pub use animation::{Animation, DocumentTimeline, KeyframeEffect};
pub use font_face::FontFace;
pub use font_face_set::FontFaceSet;
pub use network_information::NetworkInformation;
pub use xhr::{Xhr, XhrUpload};
pub use event_source::EventSource;
pub use websocket::{
    WebSocket, WebSocketCommand, WebSocketCommands, WebSocketConnector, WebSocketEvent, WebSocketEvents, WebSocketRequest,
    set_websocket_connector, websockets_open,
};
pub use file_reader::FileReader;

use untra_bindings::{DocumentReadyState, DomTypes};
use std::sync::Arc;
use untra_js::{Gc, Root, Scope};
use untra_profile::Profile;

/// Типы реализации для сгенерированных привязок. Все интерфейсы узлов
/// реализует один тип [`Node`] (вид узла — в [`NodeKind`]), все события —
/// [`Event`] (вид — [`EventKind`]). `EventTarget` реализуют [`Node`] и
/// [`Window`] и [`Screen`] (`polymorphic` в манифесте: значения — `AnyGc`);
/// `new EventTarget()` и пустые экземпляры наследников — `EventTargetImpl` (ADR 100).
/// `Screen` и `ScreenOrientation` реализует [`Screen`] (вид — [`ScreenKind`]).
pub struct Dom;

impl DomTypes for Dom {
    type Event = Event;
    type CustomEvent = Event;
    type ErrorEvent = Event;
    type PromiseRejectionEvent = Event;
    type HashChangeEvent = Event;
    type PopStateEvent = Event;
    type MessageEvent = Event;
    type UIEvent = Event;
    type FocusEvent = Event;
    type MouseEvent = Event;
    type KeyboardEvent = Event;
    type CompositionEvent = Event;
    type TextEvent = Event;
    type WheelEvent = Event;
    type ProgressEvent = Event;
    type PageTransitionEvent = Event;
    type PointerEvent = Event;
    type InputEvent = Event;
    type TouchEvent = Event;
    type Touch = Touch;
    type TouchList = TouchList;
    type SubmitEvent = Event;
    type TrackEvent = Event;
    type FormDataEvent = Event;
    type OfflineAudioCompletionEvent = Event;
    type HTMLFormElement = Node;
    type BarProp = BarProp;
    type Scheduling = Scheduling;
    type PermissionsPolicy = FeaturePolicy;
    type History = History;
    type Performance = Performance;
    type MemoryInfo = memory_info::MemoryInfo;
    type PerformanceEntry = PerformanceEntry;
    type PerformanceMark = PerformanceEntry;
    type PerformanceMeasure = PerformanceEntry;
    type PerformanceObserver = PerformanceObserver;
    type PerformanceObserverEntryList = PerformanceObserverEntryList;
    type VisibilityStateEntry = PerformanceEntry;
    type PerformanceResourceTiming = PerformanceEntry;
    type PerformanceNavigationTiming = PerformanceEntry;
    type PerformanceServerTiming = navigation_timing::ServerTiming;
    type PerformanceTimingConfidence = navigation_timing::TimingConfidence;
    type NotRestoredReasons = navigation_timing::NotRestoredReasons;
    type PerformanceTiming = navigation_timing::PerformanceTiming;
    type PerformanceNavigation = navigation_timing::PerformanceNavigation;
    type Crypto = Crypto;
    type SubtleCrypto = untra_web::SubtleCrypto;
    type CryptoKey = untra_web::CryptoKey;
    type VisualViewport = VisualViewport;
    type CrashReportContext = CrashReportContext;
    type StyleMedia = StyleMedia;
    type DOMRectReadOnly = DomRect;
    type DOMPointReadOnly = dom_matrix::DomPoint;
    type DOMPoint = dom_matrix::DomPoint;
    type DOMMatrixReadOnly = dom_matrix::DomMatrix;
    type DOMMatrix = dom_matrix::DomMatrix;
    type CanvasRenderingContext2D = canvas::Context2D;
    type CanvasGradient = canvas::CanvasGradient;
    type CanvasPattern = canvas::CanvasPattern;
    type OffscreenCanvas = event_target::EventTargetImpl;
    type OffscreenCanvasRenderingContext2D = canvas::Context2D;
    type BaseAudioContext = webaudio::Ctx;
    type OfflineAudioContext = webaudio::Ctx;
    type AudioNode = webaudio::Node;
    type AudioScheduledSourceNode = webaudio::Node;
    type AudioDestinationNode = webaudio::Node;
    type OscillatorNode = webaudio::Node;
    type GainNode = webaudio::Node;
    type DynamicsCompressorNode = webaudio::Node;
    type AnalyserNode = webaudio::Node;
    type AudioParam = webaudio::Param;
    type AudioBuffer = webaudio::Buffer;
    type Path2D = canvas::Path2D;
    type ImageData = canvas::ImageData;
    type TextMetrics = canvas::TextMetrics;
    type ImageBitmap = bitmap::ImageBitmap;
    type ImageBitmapRenderingContext = bitmap::Renderer;
    type WebGLRenderingContext = webgl::GlObject;
    type WebGL2RenderingContext = webgl::GlObject;
    type WebGLObject = webgl::GlObject;
    type WebGLActiveInfo = webgl::GlObject;
    type WebGLBuffer = webgl::GlObject;
    type WebGLFramebuffer = webgl::GlObject;
    type WebGLProgram = webgl::GlObject;
    type WebGLQuery = webgl::GlObject;
    type WebGLRenderbuffer = webgl::GlObject;
    type WebGLSampler = webgl::GlObject;
    type WebGLShader = webgl::GlObject;
    type WebGLShaderPrecisionFormat = webgl::GlObject;
    type WebGLSync = webgl::GlObject;
    type WebGLTexture = webgl::GlObject;
    type WebGLTransformFeedback = webgl::GlObject;
    type WebGLUniformLocation = webgl::GlObject;
    type WebGLVertexArrayObject = webgl::GlObject;
    type WebGLVertexArrayObjectOES = webgl::GlObject;
    type ANGLEInstancedArrays = webgl::GlObject;
    type EXTBlendMinMax = webgl::GlObject;
    type EXTClipControl = webgl::GlObject;
    type EXTColorBufferFloat = webgl::GlObject;
    type EXTColorBufferHalfFloat = webgl::GlObject;
    type EXTConservativeDepth = webgl::GlObject;
    type EXTDepthClamp = webgl::GlObject;
    type EXTFloatBlend = webgl::GlObject;
    type EXTFragDepth = webgl::GlObject;
    type EXTPolygonOffsetClamp = webgl::GlObject;
    type EXTRenderSnorm = webgl::GlObject;
    type EXTsRGB = webgl::GlObject;
    type EXTShaderTextureLOD = webgl::GlObject;
    type EXTTextureCompressionBPTC = webgl::GlObject;
    type EXTTextureCompressionRGTC = webgl::GlObject;
    type EXTTextureFilterAnisotropic = webgl::GlObject;
    type EXTTextureMirrorClampToEdge = webgl::GlObject;
    type EXTTextureNorm16 = webgl::GlObject;
    type KHRParallelShaderCompile = webgl::GlObject;
    type NVShaderNoperspectiveInterpolation = webgl::GlObject;
    type OESDrawBuffersIndexed = webgl::GlObject;
    type OESElementIndexUint = webgl::GlObject;
    type OESFboRenderMipmap = webgl::GlObject;
    type OESSampleVariables = webgl::GlObject;
    type OESShaderMultisampleInterpolation = webgl::GlObject;
    type OESStandardDerivatives = webgl::GlObject;
    type OESTextureFloat = webgl::GlObject;
    type OESTextureFloatLinear = webgl::GlObject;
    type OESTextureHalfFloat = webgl::GlObject;
    type OESTextureHalfFloatLinear = webgl::GlObject;
    type OESVertexArrayObject = webgl::GlObject;
    type OVRMultiview2 = webgl::GlObject;
    type WebGLBlendFuncExtended = webgl::GlObject;
    type WebGLClipCullDistance = webgl::GlObject;
    type WebGLColorBufferFloat = webgl::GlObject;
    type WebGLCompressedTextureASTC = webgl::GlObject;
    type WebGLCompressedTextureETC = webgl::GlObject;
    type WebGLCompressedTextureETC1 = webgl::GlObject;
    type WebGLCompressedTexturePVRTC = webgl::GlObject;
    type WebGLCompressedTextureS3TC = webgl::GlObject;
    type WebGLCompressedTextureS3TCsRGB = webgl::GlObject;
    type WebGLDebugRendererInfo = webgl::GlObject;
    type WebGLDebugShaders = webgl::GlObject;
    type WebGLDepthTexture = webgl::GlObject;
    type WebGLDrawBuffers = webgl::GlObject;
    type WebGLLoseContext = webgl::GlObject;
    type WebGLMultiDraw = webgl::GlObject;
    type WebGLPolygonMode = webgl::GlObject;
    type WebGLProvokingVertex = webgl::GlObject;
    type WebGLRenderSharedExponent = webgl::GlObject;
    type WebGLStencilTexturing = webgl::GlObject;
    type WebGLContextEvent = Event;
    type RTCPeerConnectionIceEvent = Event;
    type DOMRect = DomRect;
    type DOMRectList = DomRectList;
    type MediaQueryList = MediaQueryList;
    type MediaQueryListEvent = Event;
    type Animation = Animation;
    type AnimationEffect = KeyframeEffect;
    type KeyframeEffect = KeyframeEffect;
    type AnimationTimeline = DocumentTimeline;
    type DocumentTimeline = DocumentTimeline;
    type AnimationPlaybackEvent = Event;
    type CSSAnimation = Animation;
    type AnimationEvent = Event;
    type FontFace = FontFace;
    type FontFaceSet = FontFaceSet;
    type FontFaceSetLoadEvent = Event;
    type EventTarget = event_target::EventTargetImpl;
    type PermissionStatus = event_target::EventTargetImpl;
    type Bluetooth = event_target::EventTargetImpl;
    type BatteryManager = event_target::EventTargetImpl;
    type GPU = webgpu::Gpu;
    type GPUAdapter = webgpu::GpuAdapter;
    type GPUAdapterInfo = webgpu::GpuAdapterInfo;
    type GPUCanvasContext = webgpu_canvas::GpuCanvasContext;
    type GPUTexture = webgpu_canvas::GpuTexture;
    type GPUSupportedFeatures = webgpu::NameSet;
    type WGSLLanguageFeatures = webgpu::NameSet;
    type GPUSupportedLimits = webgpu::GpuSupportedLimits;
    type Permissions = permissions::Permissions;
    type Clipboard = event_target::EventTargetImpl;
    type ServiceWorkerContainer = event_target::EventTargetImpl;
    type ServiceWorker = event_target::EventTargetImpl;
    type ServiceWorkerRegistration = event_target::EventTargetImpl;
    type CacheStorage = cache_storage::CacheStorage;
    type Cache = cache_storage::Cache;
    type ClipboardItem = clipboard::ClipboardItem;
    type StorageManager = storage_manager::StorageManager;
    type DeprecatedStorageQuota = storage_manager::DeprecatedStorageQuota;
    type DOMError = storage_manager::DomError;
    type VideoPlaybackQuality = video_quality::VideoPlaybackQuality;
    type Navigation = navigation::Navigation;
    type NavigationHistoryEntry = navigation::NavigationHistoryEntry;
    type NavigationDestination = navigation::NavigationDestination;
    type NavigationTransition = navigation::NavigationTransition;
    type NavigationActivation = navigation::NavigationActivation;
    type NavigationPrecommitController = navigation::NavigationPrecommitController;
    type NavigateEvent = Event;
    type NavigationCurrentEntryChangeEvent = Event;
    type CustomElementRegistry = custom_elements::CustomElementRegistry;
    type NetworkInformation = NetworkInformation;
    type Geolocation = geolocation::Geolocation;
    type GeolocationPosition = geolocation::GeolocationPosition;
    type GeolocationCoordinates = geolocation::GeolocationCoordinates;
    type GeolocationPositionError = geolocation::GeolocationPositionError;
    type MediaDevices = event_target::EventTargetImpl;
    type MediaDeviceInfo = media_devices::MediaDeviceInfo;
    type InputDeviceInfo = media_devices::MediaDeviceInfo;
    type Node = Node;
    type WindowProperties = Window;
    type CharacterData = Node;
    type Comment = Node;
    type CDATASection = Node;
    type ProcessingInstruction = Node;
    type DocumentFragment = Node;
    type ShadowRoot = Node;
    type DocumentType = Node;
    type Attr = Node;
    type NamedNodeMap = NamedNodeMap;
    type NodeList = NodeList;
    type HTMLCollection = HtmlCollection;
    type HTMLFormControlsCollection = HtmlCollection;
    type HTMLOptionsCollection = HtmlCollection;
    type RadioNodeList = collections::RadioNodeList;
    type ValidityState = ValidityState;
    type MediaError = MediaError;
    type MediaSource = MediaSource;
    type SourceBuffer = SourceBuffer;
    type SourceBufferList = SourceBufferList;
    type TimeRanges = TimeRanges;
    type TrustedTypePolicyFactory = trusted_types::Factory;
    type TrustedTypePolicy = trusted_types::Policy;
    type TrustedHTML = trusted_types::TrustedValue;
    type TrustedScript = trusted_types::TrustedValue;
    type TrustedScriptURL = trusted_types::TrustedValue;
    type XPathEvaluator = xpath::XPathEvaluator;
    type XPathExpression = xpath::XPathExpression;
    type XPathResult = xpath::XPathResult;
    type DOMTokenList = DomTokenList;
    type DOMStringMap = dataset::DomStringMap;
    type CSSStyleDeclaration = cssom::CssStyleDeclaration;
    type StyleSheetList = cssom_sheets::StyleSheetList;
    type StyleSheet = cssom_sheets::CssStyleSheet;
    type CSS = css_namespace::CssNamespace;
    type CSSStyleValue = typed_om::StyleValue;
    type CSSKeywordValue = typed_om::StyleValue;
    type CSSNumericValue = typed_om::StyleValue;
    type CSSUnitValue = typed_om::StyleValue;
    type CSSMathValue = typed_om::StyleValue;
    type CSSMathSum = typed_om::StyleValue;
    type CSSMathProduct = typed_om::StyleValue;
    type CSSMathNegate = typed_om::StyleValue;
    type CSSMathInvert = typed_om::StyleValue;
    type CSSMathMin = typed_om::StyleValue;
    type CSSMathMax = typed_om::StyleValue;
    type CSSMathClamp = typed_om::StyleValue;
    type CSSPositionValue = typed_om::StyleValue;
    type CSSTransformValue = typed_om::StyleValue;
    type CSSUnparsedValue = typed_om::StyleValue;
    type CSSImageValue = typed_om::StyleValue;
    type CSSNumericArray = typed_om::NumericArray;
    type CSSTransformComponent = typed_om::TransformComponent;
    type CSSTranslate = typed_om::TransformComponent;
    type CSSRotate = typed_om::TransformComponent;
    type CSSScale = typed_om::TransformComponent;
    type CSSSkew = typed_om::TransformComponent;
    type CSSSkewX = typed_om::TransformComponent;
    type CSSSkewY = typed_om::TransformComponent;
    type CSSPerspective = typed_om::TransformComponent;
    type CSSMatrixComponent = typed_om::TransformComponent;
    type CSSVariableReferenceValue = typed_om::VariableReference;
    type StylePropertyMapReadOnly = typed_om::StylePropertyMap;
    type StylePropertyMap = typed_om::StylePropertyMap;
    type CSSStyleSheet = cssom_sheets::CssStyleSheet;
    type CSSRuleList = cssom_sheets::CssRuleList;
    type CSSRule = cssom_sheets::CssRule;
    type CSSStyleRule = cssom_sheets::CssRule;
    type CSSGroupingRule = cssom_sheets::CssRule;
    type CSSConditionRule = cssom_sheets::CssRule;
    type CSSMediaRule = cssom_sheets::CssRule;
    type CSSSupportsRule = cssom_sheets::CssRule;
    type CSSImportRule = cssom_sheets::CssRule;
    type CSSNamespaceRule = cssom_sheets::CssRule;
    type CSSLayerBlockRule = cssom_sheets::CssRule;
    type CSSLayerStatementRule = cssom_sheets::CssRule;
    type CSSNestedDeclarations = cssom_sheets::CssRule;
    type CSSFontFaceRule = cssom_sheets::CssRule;
    type CSSPageRule = cssom_sheets::CssRule;
    type CSSKeyframesRule = cssom_sheets::CssRule;
    type CSSKeyframeRule = cssom_sheets::CssRule;
    type CSSCounterStyleRule = cssom_sheets::CssRule;
    type CSSPropertyRule = cssom_sheets::CssRule;
    type CSSContainerRule = cssom_sheets::CssRule;
    type CSSScopeRule = cssom_sheets::CssRule;
    type ToggleEvent = Event;
    type CommandEvent = Event;
    type DOMImplementation = DomImplementation;
    type AbstractRange = Range;
    type NodeRange = Range;
    type Range = Range;
    type Selection = Selection;
    type StaticRange = Range;
    type DOMParser = DomParser;
    type XMLSerializer = XmlSerializer;
    type MutationObserver = MutationObserver;
    type MutationRecord = MutationRecord;
    type IntersectionObserver = IntersectionObserver;
    type IntersectionObserverEntry = IntersectionObserverEntry;
    type ResizeObserver = ResizeObserver;
    type ResizeObserverEntry = ResizeObserverEntry;
    type ResizeObserverSize = ResizeObserverSize;
    type IdleDeadline = IdleDeadline;
    type ViewTransition = ViewTransition;
    type ViewTransitionTypeSet = ViewTransitionTypeSet;
    type ElementInternals = ElementInternals;
    type CustomStateSet = CustomStateSet;
    type TreeWalker = TreeWalker;
    type NodeIterator = NodeIterator;
    type Document = Node;
    type XMLDocument = Node;
    type Element = Node;
    type HTMLElement = Node;
    type HTMLAnchorElement = Node;
    type HTMLAreaElement = Node;
    type HTMLAudioElement = Node;
    type HTMLBRElement = Node;
    type HTMLBaseElement = Node;
    type HTMLBodyElement = Node;
    type HTMLButtonElement = Node;
    type HTMLCameraElement = Node;
    type HTMLCanvasElement = Node;
    type HTMLCredentialElement = Node;
    type HTMLDListElement = Node;
    type HTMLDataElement = Node;
    type HTMLDataListElement = Node;
    type HTMLDetailsElement = Node;
    type HTMLDialogElement = Node;
    type HTMLDirectoryElement = Node;
    type HTMLDivElement = Node;
    type HTMLEmbedElement = Node;
    type HTMLFencedFrameElement = Node;
    type HTMLFieldSetElement = Node;
    type HTMLFontElement = Node;
    type HTMLFrameElement = Node;
    type HTMLFrameSetElement = Node;
    type HTMLGeolocationElement = Node;
    type HTMLHRElement = Node;
    type HTMLHeadElement = Node;
    type HTMLHeadingElement = Node;
    type HTMLHtmlElement = Node;
    type HTMLIFrameElement = Node;
    type HTMLImageElement = Node;
    type HTMLInputElement = Node;
    type HTMLInstallElement = Node;
    type HTMLLIElement = Node;
    type HTMLLabelElement = Node;
    type HTMLLegendElement = Node;
    type HTMLLinkElement = Node;
    type HTMLLoginElement = Node;
    type HTMLMapElement = Node;
    type HTMLMarqueeElement = Node;
    type HTMLMediaElement = Node;
    type HTMLMenuBarElement = Node;
    type HTMLMenuElement = Node;
    type HTMLMenuItemElement = Node;
    type HTMLMenuListElement = Node;
    type HTMLMetaElement = Node;
    type HTMLMeterElement = Node;
    type HTMLMicrophoneElement = Node;
    type HTMLModElement = Node;
    type HTMLOListElement = Node;
    type HTMLObjectElement = Node;
    type HTMLOptGroupElement = Node;
    type HTMLOptionElement = Node;
    type HTMLOutputElement = Node;
    type HTMLParagraphElement = Node;
    type HTMLParamElement = Node;
    type HTMLPersistentWidgetElement = Node;
    type HTMLPictureElement = Node;
    type HTMLPreElement = Node;
    type HTMLProgressElement = Node;
    type HTMLQuoteElement = Node;
    type HTMLScriptElement = Node;
    type HTMLSelectElement = Node;
    type HTMLSelectedContentElement = Node;
    type HTMLSlotElement = Node;
    type HTMLSourceElement = Node;
    type HTMLSpanElement = Node;
    type HTMLStyleElement = Node;
    type HTMLSubMenuElement = Node;
    type HTMLTableCaptionElement = Node;
    type HTMLTableCellElement = Node;
    type HTMLTableColElement = Node;
    type HTMLTableElement = Node;
    type HTMLTableRowElement = Node;
    type HTMLTableSectionElement = Node;
    type HTMLTemplateElement = Node;
    type HTMLTextAreaElement = Node;
    type HTMLTimeElement = Node;
    type HTMLTitleElement = Node;
    type HTMLTrackElement = Node;
    type HTMLUListElement = Node;
    type HTMLUnknownElement = Node;
    type HTMLUserMediaElement = Node;
    type HTMLVideoElement = Node;
    type SVGElement = Node;
    type SVGAnimatedString = svg_element::SvgAnimatedString;
    type SVGScriptElement = Node;
    type SVGAElement = Node;
    type MathMLElement = Node;
    type Text = Node;
    type Window = Window;
    type Location = Location;
    type Navigator = Navigator;
    type NavigatorUAData = NavigatorUaData;
    type UserActivation = UserActivation;
    type PluginArray = PluginArray;
    type MimeTypeArray = MimeTypeArray;
    type Plugin = Plugin;
    type MimeType = MimeType;
    type DOMStringList = DomStringList;
    type Screen = Screen;
    type ScreenOrientation = Screen;
    type DOMException = DomException;
    type QuotaExceededError = DomException;
    type AbortController = AbortController;
    type AbortSignal = AbortSignal;
    type Scheduler = scheduler::Scheduler;
    type TaskController = AbortController;
    type TaskSignal = AbortSignal;
    type TaskPriorityChangeEvent = Event;
    type MessageChannel = MessageChannel;
    type MessagePort = MessagePort;
    type TextTrackList = text_track::TextTrackList;
    type TextTrack = text_track::TextTrack;
    type TextTrackCue = text_track::TextTrackCue;
    type VTTCue = text_track::TextTrackCue;
    type TextTrackCueList = text_track::TextTrackCueList;
    type BroadcastChannel = broadcast_channel::BroadcastChannel;
    type CookieStore = cookie_store::CookieStore;
    type CookieChangeEvent = Event;
    type RTCPeerConnection = webrtc::PeerConnection;
    type RTCDataChannel = webrtc::DataChannel;
    type RTCSessionDescription = webrtc::SessionDescription;
    type RTCIceCandidate = webrtc::IceCandidate;
    type Worker = Worker;
    type WorkerGlobalScope = WorkerScope;
    type DedicatedWorkerGlobalScope = WorkerScope;
    type WorkerLocation = WorkerLocation;
    type WorkerNavigator = Navigator;
    type XMLHttpRequestEventTarget = Xhr;
    type XMLHttpRequestUpload = XhrUpload;
    type XMLHttpRequest = Xhr;
    type FileReader = FileReader;
    type IDBFactory = idb::IdbFactory;
    type IDBRequest = idb::IdbRequest;
    type IDBOpenDBRequest = idb::IdbRequest;
    type IDBDatabase = idb::IdbDatabase;
    type IDBTransaction = idb::IdbTransaction;
    type IDBObjectStore = idb::IdbObjectStore;
    type IDBIndex = idb::IdbIndex;
    type IDBCursor = idb::IdbCursor;
    type IDBCursorWithValue = idb::IdbCursor;
    type IDBKeyRange = idb::IdbKeyRange;
    type IDBRecord = idb::IdbRecord;
    type IDBVersionChangeEvent = Event;
    type EventSource = EventSource;
    type WebSocket = WebSocket;
    type CloseEvent = Event;
    type SecurityPolicyViolationEvent = Event;
    // untra-web
    type URL = untra_web::Url;
    type URLSearchParams = untra_web::UrlSearchParams;
    type TextEncoder = untra_web::TextEncoder;
    type TextDecoder = untra_web::TextDecoder;
    type Headers = untra_web::Headers;
    type Blob = untra_web::Blob;
    type File = untra_web::Blob;
    type FileList = FileList;
    type DataTransfer = DataTransfer;
    type DataTransferItem = DataTransferItem;
    type DataTransferItemList = DataTransferItemList;
    type FormData = untra_web::FormData;
    type Storage = untra_web::Storage;
    type Request = untra_web::Request;
    type Response = untra_web::Response;
    type ReadableStream = untra_web::ReadableStream;
    type ReadableStreamDefaultReader = untra_web::ReadableStreamDefaultReader;
    type ReadableStreamBYOBReader = untra_web::ReadableStreamByobReader;
    type ReadableStreamDefaultController = untra_web::ReadableStreamDefaultController;
    type ReadableByteStreamController = untra_web::ReadableByteStreamController;
    type ReadableStreamBYOBRequest = untra_web::ReadableStreamByobRequest;
    type WritableStream = untra_web::WritableStream;
    type WritableStreamDefaultWriter = untra_web::WritableStreamDefaultWriter;
    type WritableStreamDefaultController = untra_web::WritableStreamDefaultController;
    type TransformStream = untra_web::TransformStream;
    type TransformStreamDefaultController = untra_web::TransformStreamDefaultController;
    type ByteLengthQueuingStrategy = untra_web::ByteLengthQueuingStrategy;
    type CountQueuingStrategy = untra_web::CountQueuingStrategy;
    type CompressionStream = untra_web::CompressionStream;
    type DecompressionStream = untra_web::DecompressionStream;
    type TextDecoderStream = untra_web::TextDecoderStream;
    type TextEncoderStream = untra_web::TextEncoderStream;

    /// Пустой экземпляр наследника `EventTarget` — самостоятельная цель событий (ADR 100).
    fn event_target<'s>(cx: &mut Scope<'s, '_>, iface: &'static str) -> Option<Gc<'s, event_target::EventTargetImpl>> {
        Some(event_target::EventTargetImpl::new(cx, iface))
    }

    fn ce_push(cx: &mut Scope<'_, '_>) {
        let _ = cx;
        custom_elements::push();
    }

    fn ce_pop(cx: &mut Scope<'_, '_>) {
        custom_elements::pop(cx);
    }

    fn ce_abort(cx: &mut Scope<'_, '_>) {
        custom_elements::abort(cx);
    }

    fn html_constructor_check<'s>(
        cx: &mut Scope<'s, '_>,
        iface: &'static str,
        new_target: untra_js::JsObject<'s>,
    ) -> untra_js::Fallible<()> {
        custom_elements::constructor_check(cx, iface, new_target)
    }

    fn html_constructor_element<'s>(
        cx: &mut Scope<'s, '_>,
        new_target: untra_js::JsObject<'s>,
    ) -> untra_js::Fallible<Gc<'s, Node>> {
        custom_elements::constructor_element(cx, new_target)
    }

    /// Blink `BindingSecurity::ShouldAllowAccessTo` → `CanAccessWindow`: окно цели — окно
    /// документа узла (у документа — его собственное, Blink `GetDocument().domWindow()`) или
    /// само окно; без окна цели или вызывающего — отказ; иначе — одно происхождение окон
    /// (`document.domain` меняется только на то же значение, origin-domain совпадает с ним).
    fn allow_access<'s>(
        cx: &mut Scope<'s, '_>,
        accessing: Option<untra_js::AnyGc<'s>>,
        target: untra_js::AnyGc<'s>,
    ) -> bool {
        let Some(accessing) = accessing.and_then(|a| a.downcast::<Window>()) else { return false };
        let target = if let Some(w) = target.downcast::<Window>() {
            Some(w)
        } else if let Some(n) = target.downcast::<Node>() {
            let doc = Node::owner_document(n, cx).unwrap_or(n);
            if doc.is_document() { node::window_of(cx, doc) } else { None }
        } else {
            target.downcast::<location::Location>().map(|l| l.window(cx))
        };
        target.is_some_and(|t| Gc::ptr_eq(t, accessing) || accessing.same_origin(cx, &t))
    }

    /// Blink `DOMWindow::SanitizedCrossDomainAccessErrorMessage` (политика «allowed»:
    /// все кадры — в одном агенте): без окна вызывающего или кадра цели (окно цели
    /// закрыто) — пусто; иначе — происхождение окна вызывающего.
    fn access_denied_message<'s>(
        cx: &mut Scope<'s, '_>,
        accessing: Option<untra_js::AnyGc<'s>>,
        target: Option<untra_js::AnyGc<'s>>,
    ) -> String {
        let Some(accessing) = accessing.and_then(|a| a.downcast::<Window>()) else { return String::new() };
        let target = target.and_then(|t| {
            t.downcast::<Window>().or_else(|| t.downcast::<location::Location>().map(|l| l.window(cx)))
        });
        if target.is_none_or(|t| t.is_closed(cx)) {
            return String::new();
        }
        let origin = accessing.origin_text(cx);
        format!("Blocked a frame with origin \"{origin}\" from accessing a cross-origin frame.")
    }
}

/// Новый пустой документ.
pub fn new_document<'s>(scope: &mut Scope<'s, '_>) -> Gc<'s, Node> {
    Node::new(scope, NodeKind::Document { ty: crate::node::DocType::Html })
}

/// Окно для документа с URL `url` (без навигации — `about:blank`): по нему
/// `location`, `document.URL`, происхождение и безопасность контекста. `profile` —
/// профиль устройства (`navigator`, `screen`, размеры окна); `None` — эти члены
/// ведут себя как заглушки.
pub fn new_window<'s>(
    scope: &mut Scope<'s, '_>,
    document: Gc<'s, Node>,
    url: url::Url,
    profile: Option<Arc<Profile>>,
) -> Gc<'s, Window> {
    blob_registry();
    install_thread(scope);
    Window::new(scope, document, url, profile)
}

/// Связь untra-web с ядром на потоке изолята (окна и воркера): окружение, сигналы, порты,
/// переносимые типы. Без неё на потоке воркера относительные URL не разбираются, `blob:` не
/// находится, `Request.signal` не следует за сигналом.
pub(crate) fn install_thread(scope: &mut Scope<'_, '_>) {
    untra_web::set_environment(std::rc::Rc::new(GlobalEnvironment));
    untra_web::set_abort_signals(std::rc::Rc::new(StreamSignals));
    untra_web::set_cross_realm_port(std::rc::Rc::new(messaging::StreamPorts));
    untra_js::register_transferable::<MessagePort>(scope);
    untra_js::register_transferable::<untra_web::ReadableStream>(scope);
    untra_js::register_transferable::<untra_web::WritableStream>(scope);
    untra_js::register_transferable::<untra_web::TransformStream>(scope);
}

/// Окружение ядра untra-web (ADR 033): базовый URL — «document base URL» окна
/// текущего контекста, у воркера — URL его скрипта (HTML «API base URL» воркера).
struct GlobalEnvironment;

impl untra_web::Environment for GlobalEnvironment {
    fn base_url(&self, cx: &mut Scope<'_, '_>) -> Option<url::Url> {
        let g = untra_js::current_global(cx)?;
        if let Some(w) = g.downcast::<Window>() {
            return address::to_boundary(&Window::base_url(w, cx));
        }
        address::to_boundary(g.downcast::<WorkerScope>()?.url())
    }

    /// Blink `GetSecurityOrigin()`: происхождение документа окна (`window.origin`), а не базового
    /// URL — `<base href>` не влияет, `about:blank`/`srcdoc` наследуют создателя, sandbox без
    /// `allow-same-origin` — `null`. У воркера — происхождение URL его скрипта.
    fn security_origin(&self, cx: &mut Scope<'_, '_>) -> Option<String> {
        let g = untra_js::current_global(cx)?;
        if let Some(w) = g.downcast::<Window>() {
            return Some(w.origin_text(cx));
        }
        g.downcast::<WorkerScope>().map(|s| s.origin())
    }

    fn os_family(&self, cx: &mut Scope<'_, '_>) -> untra_web::OsFamily {
        compression::os_family(cx)
    }
}

thread_local! {
    /// Реестр `blob:` URL агента-кластера этого потока (окна и его воркеры делят его).
    static BLOB_REGISTRY: std::cell::OnceCell<untra_web::BlobUrlRegistry> = const { std::cell::OnceCell::new() };
}

/// Реестр `blob:` URL потока: при первом обращении — новый, он же ставится untra-web.
pub(crate) fn blob_registry() -> untra_web::BlobUrlRegistry {
    BLOB_REGISTRY.with(|r| {
        r.get_or_init(|| {
            let reg = untra_web::BlobUrlRegistry::default();
            untra_web::set_blob_registry(reg.clone());
            reg
        })
        .clone()
    })
}

/// Поток воркера получает реестр создателя (вложенные воркеры — тот же).
pub(crate) fn adopt_blob_registry(reg: untra_web::BlobUrlRegistry) {
    BLOB_REGISTRY.with(|r| {
        if r.get().is_none() {
            untra_web::set_blob_registry(reg.clone());
            let _ = r.set(reg);
        }
    });
}

/// Хранилище cookies документа окна (ADR 029): `document.cookie` читает и пишет в него;
/// `None` — cookies нет (геттер — пусто). Задаётся один раз, до разбора.
pub fn set_cookie_store(window: Gc<'_, Window>, store: Option<Arc<dyn CookieStore>>) {
    if let Some(s) = store {
        let _ = window.cookies_set(s);
    }
}

/// Пространства имён Web Storage окна: `local` — `localStorage` сессии (профиля), `session` —
/// `sessionStorage` вкладки (переживает навигации). `None` — своё пустое у окна. Задаются один
/// раз, до разбора; без вызова — оба свои, создаются первым обращением.
pub fn set_storage<'s>(
    cx: &mut Scope<'s, '_>,
    window: Gc<'s, Window>,
    local: Option<untra_web::StorageNamespace>,
    session: Option<untra_web::StorageNamespace>,
) {
    if local.is_some() || session.is_some() {
        Window::storage_set(window, cx, local.unwrap_or_default(), session.unwrap_or_default());
    }
}

/// IndexedDB страницы (ADR 073): база сессии — `host`; `None` — своя в памяти у страницы.
/// Окна и воркеры потока подключаются к ней клиентами.
pub fn set_idb(host: Option<untra_web::idb::IdbHost>) {
    idb::set_host(host);
}

/// Данные загрузки документа окна: кодировка (`characterSet`, имя по Encoding Standard) и тип
/// (`contentType`, без параметров); до разбора, повторный вызов заменяет.
pub fn set_document_info(window: Gc<'_, Window>, encoding: &str, content_type: &str) {
    window.load_info_set((encoding.to_string(), content_type.to_string()));
}

/// Вид скрипта по HTML «prepare the script element», шаги 7–8: тип пуст или
/// отсутствует (и нет `language`) или «JavaScript MIME type essence match» —
/// классический; `module`, `importmap` — свои виды; иное — не скрипт.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptKind {
    Classic,
    Module,
    ImportMap,
}

/// Элемент `script`, вставленный разборщиком: элемент, вид, атрибуты на момент
/// разбора и текст (для inline). `src` — значение атрибута как есть (разбор
/// URL — относительно базового URL документа, у вызывающего).
pub struct ParsedScript {
    pub element: Root<Node>,
    pub kind: ScriptKind,
    pub src: Option<String>,
    /// Атрибут `async` или «force async» (у вставленного не разборщиком, пока не тронут
    /// `async`; Blink `AsyncAttributeValue() || force_async_`).
    pub is_async: bool,
    pub defer: bool,
    pub nomodule: bool,
    /// Атрибут `crossorigin` есть (режим запроса — CORS).
    pub crossorigin: bool,
    pub text: String,
    /// Строка документа (с 1), с которой начинается текст (сразу после `>` открывающего тега);
    /// 0 — неизвестно (не от разборщика). Столбца нет: html5ever даёт только номер строки токена.
    pub line: u32,
}

/// Тип навигации, который показывает документ (`blink::IsSupportedMimeType`; без параметров, в
/// нижнем регистре).
pub fn is_supported_mime(essence: &str) -> bool {
    mime::is_supported(essence)
}

/// HTML «JavaScript MIME type essence match» (без параметров, регистр ASCII
/// не важен).
pub fn is_javascript_mime(essence: &str) -> bool {
    matches!(
        essence.to_ascii_lowercase().as_str(),
        "application/ecmascript"
            | "application/javascript"
            | "application/x-ecmascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "text/javascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
            | "text/x-ecmascript"
            | "text/x-javascript"
    )
}

/// Вид скрипта по атрибутам `type` и `language` (HTML «prepare the script
/// element», шаги 7–8); `None` — не скрипт.
pub(crate) fn script_kind(ty: Option<String>, language: Option<String>) -> Option<ScriptKind> {
    let ws = |c: char| matches!(c, ' ' | '\t' | '\n' | '\x0c' | '\r');
    let ty = match (ty, language) {
        (Some(t), _) if t.is_empty() => return Some(ScriptKind::Classic),
        (None, None) => return Some(ScriptKind::Classic),
        (None, Some(l)) if l.is_empty() => return Some(ScriptKind::Classic),
        (None, Some(l)) => format!("text/{l}"),
        (Some(t), _) => t.trim_matches(ws).to_string(),
    };
    if is_javascript_mime(&ty) {
        Some(ScriptKind::Classic)
    } else if ty.eq_ignore_ascii_case("module") {
        Some(ScriptKind::Module)
    } else if ty.eq_ignore_ascii_case("importmap") {
        Some(ScriptKind::ImportMap)
    } else {
        None
    }
}

/// Blink `IsScriptElement`: `script` пространства HTML или SVG.
pub(crate) fn is_script_name(name: &html5ever::QualName) -> bool {
    name.local == html5ever::local_name!("script") && (name.ns == html5ever::ns!(html) || name.ns == html5ever::ns!(svg))
}

/// Blink `SVGURIReference::LegacyHrefString`: `href`, иначе `xlink:href`.
pub(crate) fn svg_href<'s>(scope: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<String> {
    n.attribute(scope, "href").or_else(|| {
        n.with_attrs(scope, |a| {
            a.iter()
                .find(|x| x.name.ns == html5ever::ns!(xlink) && x.name.local == html5ever::local_name!("href"))
                .map(|x| x.value.clone())
        })
    })
}

/// Корень узла с учётом теней (DOM «shadow-including root»: от корня тени — к хозяину); узел
/// подключён к документу `d`, если корень — `d` (Blink `Node::isConnected`).
pub fn shadow_including_root<'s>(scope: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Gc<'s, Node> {
    shadow::including_root(scope, n)
}

/// Элемент `script` пространства HTML или SVG с типом скрипта: атрибуты и текст сейчас
/// (HTML «prepare the script element» для вставленного разборщиком); иначе `None`.
/// У SVG (Blink `SVGScriptElement`): адрес — `href`, иначе `xlink:href`; есть `async`;
/// `language`, `defer`, `nomodule`, `crossorigin` нет.
pub fn parsed_script<'s>(scope: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<ParsedScript> {
    let name = n.qual_name().filter(|q| is_script_name(q))?;
    let html = name.ns == html5ever::ns!(html);
    let ty = n.attribute(scope, "type");
    let language = if html { n.attribute(scope, "language") } else { None };
    let kind = script_kind(ty, language)?;
    let src = if html {
        n.attribute(scope, "src")
    } else {
        svg_href(scope, n)
    };
    let html_flag = |scope: &mut Scope<'s, '_>, name: &str| html && n.attribute(scope, name).is_some();
    Some(ParsedScript {
        element: Root::new(n),
        kind,
        src,
        is_async: n.attribute(scope, "async").is_some() || script::force_async(scope, n),
        defer: html_flag(scope, "defer"),
        nomodule: html_flag(scope, "nomodule"),
        crossorigin: html_flag(scope, "crossorigin"),
        text: node::child_text_content(scope, n),
        line: n.parser_line(),
    })
}

/// HTML «fire an event» `type_` у элемента (не всплывает, не отменяется):
/// `load`/`error` элемента `script`.
pub fn fire_element_event<'s>(scope: &mut Scope<'s, '_>, element: Gc<'s, Node>, type_: &str) {
    events::fire(scope, events::Target::Node(element), type_, false);
}

/// HTML «document base URL» документа окна (`<base href>`, иначе URL документа).
pub fn document_base_url<'s>(scope: &mut Scope<'s, '_>, window: Gc<'s, Window>) -> url::Url {
    let base = Window::base_url(window, scope);
    address::to_boundary(&base).unwrap_or_else(|| url::Url::parse(node::ABOUT_BLANK).expect("about:blank — URL"))
}

/// HTML «the end» после разбора и inline-скриптов, как Chrome 157 для документа
/// без подресурсов — без уступки циклу событий: готовность «interactive»
/// (`readystatechange`), `DOMContentLoaded` на документе, готовность «complete»
/// (`readystatechange`) и `load` на окне; микрозадачи — после каждого слушателя
/// (стек JS пуст). Таймер 0 мс из inline-скрипта срабатывает после `load`.
pub fn finish_parsing<'s>(scope: &mut Scope<'s, '_>, window: Gc<'s, Window>) {
    document_interactive(scope, window);
    content_loaded(scope, window);
    window_loaded(scope, window);
}

/// HTML «the end», шаг 3: готовность «interactive» (`readystatechange`).
pub fn document_interactive<'s>(scope: &mut Scope<'s, '_>, window: Gc<'s, Window>) {
    let doc = window.document(scope);
    node::set_ready(scope, doc, DocumentReadyState::Interactive);
    // Blink `Document::FinishedParsing` → `BeginLifecycleUpdatesIfRenderingReady`.
    render_blocking::parsing_finished(scope, window);
}

/// HTML «the end», шаг 6: `DOMContentLoaded` на документе (всплывает до окна), затем
/// фрагмент URL — цель `:target` (Blink `FrameLoader::FinishedParsing` → `ProcessFragment`).
pub fn content_loaded<'s>(scope: &mut Scope<'s, '_>, window: Gc<'s, Window>) {
    let doc = window.document(scope);
    navigation_timing::on_content_loaded(scope, &window, false);
    events::fire(scope, events::Target::Node(doc), "DOMContentLoaded", true);
    navigation_timing::on_content_loaded(scope, &window, true);
    document::process_fragment(scope, window, true, false);
    // Blink `Document::FinishedParsing`: стиль обновляется до конца загрузки (изображения стилей).
    frame_view::update_style(scope, window);
}

/// HTML «the end», шаг 8: готовность «complete» (`readystatechange`), `load` на
/// окне («legacy target override»), затем «completely loaded».
///
/// Пока кадры-потомки грузятся или идёт рассылка `load` этого окна, всё это откладывается до их
/// конца (Blink `Document::ShouldComplete`). У окна кадра после `load` окна — `load`
/// элемента-владельца, затем родитель проверяет конец своей загрузки. Уже разосланный `load`
/// (документ открыт `document.open` внутри рассылки) не повторяется.
pub fn window_loaded<'s>(scope: &mut Scope<'s, '_>, window: Gc<'s, Window>) {
    if frames::defer_load(scope, window) {
        return;
    }
    complete_load(scope, window);
    frames::loaded(scope, window);
}

/// Blink `Document::CheckCompletedInternal` → `DispatchLoadEventAndFinalize`: «complete»; если
/// `load` ещё не рассылался — `load` окна, `load` элемента-владельца кадра, «completely loaded»;
/// затем загрузка объявлена законченной (`SetSentDidFinishLoad`).
pub(crate) fn complete_load<'s>(scope: &mut Scope<'s, '_>, window: Gc<'s, Window>) {
    let doc = window.document(scope);
    node::set_ready(scope, doc, DocumentReadyState::Complete);
    if window.load_progress(scope) == window::LOAD_NOT_RUN {
        window.set_load_progress(scope, window::LOAD_IN_PROGRESS);
        navigation_timing::on_load_event(scope, &window, false);
        events::fire_with_document_target(scope, window, "load");
        navigation_timing::on_load_event(scope, &window, true);
        frames::fire_owner_load(scope, window);
        // HTML «the end»: «completely loaded» — после рассылки `load`.
        window.set_load_progress(scope, window::LOAD_COMPLETED);
        // Blink `Document::ImplicitClose` → `FontFaceSetDocument::DidLayout`: сигнал `ready`.
        font_face_set::did_layout(scope, window);
        // Blink `Document::ImplicitClose` → `LocalFrameClient::DispatchDidHandleOnloadEvents`.
        frames::onload_handled(scope, window);
    }
    frames::load_finished(scope, window);
    // Blink `Document::CheckCompleted` → `HttpRefreshScheduler::MaybeStartTimer`.
    refresh::maybe_start_timer(scope, window);
}

/// `document.title` (для проверок и CLI).
pub fn document_title<'s>(scope: &mut Scope<'s, '_>, document: Gc<'s, Node>) -> String {
    <Node as untra_bindings::DocumentMethods<Dom>>::title(document, scope)
}

/// Исполнение скрипта: документ на момент начала и прежний `currentScript`.
type ScriptRun = (Root<Node>, Option<Root<Node>>);

thread_local! {
    /// Вложенные исполнения скриптов: документ на момент начала (`None` — элемент вне
    /// документа) и прежний `currentScript` — для восстановления.
    static SCRIPTS: std::cell::RefCell<Vec<Option<ScriptRun>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// HTML «prepare the script element», шаг «block rendering» (Blink `ScriptLoader::PrepareScript`
/// → `AddPendingScript`): внешний скрипт с разобранным адресом или inline-модуль `element`
/// (`classic` — классический) блокирует отрисовку документа, если он «potentially render-blocking»
/// и у документа ещё нет `body`. Снимает [`script_render_unblock`]. Вызывает страница.
pub fn script_render_block<'s>(scope: &mut Scope<'s, '_>, element: Gc<'s, Node>, classic: bool) {
    render_blocking::script_prepared(scope, element, classic);
}

/// Запрос внешнего скрипта `element` блокирует отрисовку — поле [`ResourceInfo::render_blocking`]
/// (Blink `IsPotentiallyRenderBlocking`; `classic` — классический).
pub fn script_render_blocking<'s>(scope: &mut Scope<'s, '_>, element: Gc<'s, Node>, classic: bool) -> bool {
    render_blocking::script_blocks(scope, element, classic)
}

/// HTML «execute the script element», шаг «unblock rendering» (Blink `ExecuteScriptBlock` →
/// `RemovePendingScript`): до исполнения, в том числе неудачной загрузки. Вызывает страница.
pub fn script_render_unblock<'s>(scope: &mut Scope<'s, '_>, element: Gc<'s, Node>) {
    render_blocking::script_done(scope, element);
}

/// HTML «execute the script element», шаги 1–2: `script` ещё в документе окна `window`, где
/// подготовлен; перенесённый в другой не исполняется и событий не получает (Blink
/// `PendingScript::ExecuteScriptBlock`: `original_element_document_`).
pub fn script_in_window_document<'s>(scope: &mut Scope<'s, '_>, element: Gc<'s, Node>, window: Gc<'s, Window>) -> bool {
    let doc = window.document(scope);
    Node::owner_document(element, scope).is_some_and(|d| Gc::ptr_eq(d, doc))
}

/// HTML «execute a script element» (классический): `document.currentScript` — элемент
/// на время исполнения (у модулей и в обработчиках — `null`). Документ берётся до
/// исполнения (шаг «document»), прежнее значение запоминается. Вызывает страница, в паре
/// с [`clear_current_script`].
pub fn set_current_script<'s>(scope: &mut Scope<'s, '_>, element: Gc<'s, Node>) {
    let saved = node::doc_of(scope, element).map(|doc| {
        let rare = doc.ensure_rare(scope);
        let prev = rare.current_script.get(scope).map(Root::new);
        rare.set_current_script(scope, Some(element));
        (Root::new(doc), prev)
    });
    SCRIPTS.with(|s| s.borrow_mut().push(saved));
}

/// После исполнения: `currentScript` документа, взятого в [`set_current_script`], —
/// прежнее значение (HTML: «old script element»), даже если элемент перенесён.
pub fn clear_current_script(scope: &mut Scope<'_, '_>) {
    let Some(Some((doc, prev))) = SCRIPTS.with(|s| s.borrow_mut().pop()) else { return };
    let doc = doc.get(scope);
    let prev = prev.map(|p| p.get(scope));
    doc.ensure_rare(scope).set_current_script(scope, prev);
}

/// Текущие значения поля формы (для снимка страницы): что заполнено сейчас, а не
/// значение по умолчанию из разметки.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FieldState {
    /// `value` у `input` (кроме `checkbox`/`radio` без значения — там тоже `value`),
    /// `textarea`, `select` (значение выбранного пункта), `option`.
    pub value: Option<String>,
    /// «Проверенность» `input type=checkbox|radio`.
    pub checked: Option<bool>,
    /// Выбранность `option`.
    pub selected: Option<bool>,
    /// Выключенность: свой `disabled` или предок `fieldset[disabled]` (у `option` — и `optgroup`).
    pub disabled: Option<bool>,
    /// `readonly` у `input` и `textarea`; `None` у `select` и `option`.
    pub readonly: Option<bool>,
    /// `required` у `input`, `textarea`, `select`; `None` у `option`.
    pub required: Option<bool>,
    /// `true` — все ограничения выполнены (или поле не кандидат на проверку); `None` —
    /// у `option`, где проверки нет.
    pub valid: Option<bool>,
}

/// Текущее состояние поля `el`; `None` — не `input`, `textarea`, `select` и не `option`.
pub fn field_state<'s>(scope: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<FieldState> {
    forms::field_state(scope, el)
}

/// То же по `id` элемента документа (для проверок и CLI).
pub fn field_state_by_id<'s>(scope: &mut Scope<'s, '_>, document: Gc<'s, Node>, id: &str) -> Option<FieldState> {
    let el = document::element_by_id(scope, document, id)?;
    forms::field_state(scope, el)
}
