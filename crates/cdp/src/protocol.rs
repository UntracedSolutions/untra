// Сгенерировано crates/cdp/examples/gen_protocol.rs из .pdl Chromium 157.0.8103.78 (js_protocol — V8 152.2.0).
// Не править руками: правится генератор (ADR 055 п. 6).

pub mod browser {
    #![allow(unused_imports)]
    pub type BrowserContextID = String;
    pub type WindowID = i64;
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum WindowState {
        #[serde(rename = "normal")]
        Normal,
        #[serde(rename = "minimized")]
        Minimized,
        #[serde(rename = "maximized")]
        Maximized,
        #[serde(rename = "fullscreen")]
        Fullscreen,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct Bounds {
        #[serde(rename = "left", default, skip_serializing_if = "Option::is_none")]
        pub left: Option<i64>,
        #[serde(rename = "top", default, skip_serializing_if = "Option::is_none")]
        pub top: Option<i64>,
        #[serde(rename = "width", default, skip_serializing_if = "Option::is_none")]
        pub width: Option<i64>,
        #[serde(rename = "height", default, skip_serializing_if = "Option::is_none")]
        pub height: Option<i64>,
        #[serde(rename = "windowState", default, skip_serializing_if = "Option::is_none")]
        pub window_state: Option<WindowState>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum PermissionType {
        #[serde(rename = "ar")]
        Ar,
        #[serde(rename = "audioCapture")]
        AudioCapture,
        #[serde(rename = "automaticFullscreen")]
        AutomaticFullscreen,
        #[serde(rename = "backgroundFetch")]
        BackgroundFetch,
        #[serde(rename = "backgroundSync")]
        BackgroundSync,
        #[serde(rename = "cameraPanTiltZoom")]
        CameraPanTiltZoom,
        #[serde(rename = "capturedSurfaceControl")]
        CapturedSurfaceControl,
        #[serde(rename = "clipboardReadWrite")]
        ClipboardReadWrite,
        #[serde(rename = "clipboardSanitizedWrite")]
        ClipboardSanitizedWrite,
        #[serde(rename = "displayCapture")]
        DisplayCapture,
        #[serde(rename = "durableStorage")]
        DurableStorage,
        #[serde(rename = "geolocation")]
        Geolocation,
        #[serde(rename = "handTracking")]
        HandTracking,
        #[serde(rename = "idleDetection")]
        IdleDetection,
        #[serde(rename = "keyboardLock")]
        KeyboardLock,
        #[serde(rename = "localFonts")]
        LocalFonts,
        #[serde(rename = "localNetwork")]
        LocalNetwork,
        #[serde(rename = "localNetworkAccess")]
        LocalNetworkAccess,
        #[serde(rename = "loopbackNetwork")]
        LoopbackNetwork,
        #[serde(rename = "midi")]
        Midi,
        #[serde(rename = "midiSysex")]
        MidiSysex,
        #[serde(rename = "nfc")]
        Nfc,
        #[serde(rename = "notifications")]
        Notifications,
        #[serde(rename = "paymentHandler")]
        PaymentHandler,
        #[serde(rename = "periodicBackgroundSync")]
        PeriodicBackgroundSync,
        #[serde(rename = "pointerLock")]
        PointerLock,
        #[serde(rename = "protectedMediaIdentifier")]
        ProtectedMediaIdentifier,
        #[serde(rename = "sensors")]
        Sensors,
        #[serde(rename = "smartCard")]
        SmartCard,
        #[serde(rename = "speakerSelection")]
        SpeakerSelection,
        #[serde(rename = "storageAccess")]
        StorageAccess,
        #[serde(rename = "topLevelStorageAccess")]
        TopLevelStorageAccess,
        #[serde(rename = "videoCapture")]
        VideoCapture,
        #[serde(rename = "vr")]
        Vr,
        #[serde(rename = "wakeLockScreen")]
        WakeLockScreen,
        #[serde(rename = "wakeLockSystem")]
        WakeLockSystem,
        #[serde(rename = "webAppInstallation")]
        WebAppInstallation,
        #[serde(rename = "webPrinting")]
        WebPrinting,
        #[serde(rename = "windowManagement")]
        WindowManagement,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum PermissionSetting {
        #[serde(rename = "granted")]
        Granted,
        #[serde(rename = "denied")]
        Denied,
        #[serde(rename = "prompt")]
        Prompt,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct PermissionDescriptor {
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "sysex", default, skip_serializing_if = "Option::is_none")]
        pub sysex: Option<bool>,
        #[serde(rename = "userVisibleOnly", default, skip_serializing_if = "Option::is_none")]
        pub user_visible_only: Option<bool>,
        #[serde(rename = "allowWithoutSanitization", default, skip_serializing_if = "Option::is_none")]
        pub allow_without_sanitization: Option<bool>,
        #[serde(rename = "allowWithoutGesture", default, skip_serializing_if = "Option::is_none")]
        pub allow_without_gesture: Option<bool>,
        #[serde(rename = "panTiltZoom", default, skip_serializing_if = "Option::is_none")]
        pub pan_tilt_zoom: Option<bool>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum BrowserCommandId {
        #[serde(rename = "openTabSearch")]
        OpenTabSearch,
        #[serde(rename = "closeTabSearch")]
        CloseTabSearch,
        #[serde(rename = "openGlic")]
        OpenGlic,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct Bucket {
        #[serde(rename = "low")]
        pub low: i64,
        #[serde(rename = "high")]
        pub high: i64,
        #[serde(rename = "count")]
        pub count: i64,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct Histogram {
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "sum")]
        pub sum: i64,
        #[serde(rename = "count")]
        pub count: i64,
        #[serde(rename = "buckets")]
        pub buckets: Vec<Bucket>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetPermissionParams {
        #[serde(rename = "permission")]
        pub permission: PermissionDescriptor,
        #[serde(rename = "setting")]
        pub setting: PermissionSetting,
        #[serde(rename = "origin", default, skip_serializing_if = "Option::is_none")]
        pub origin: Option<String>,
        #[serde(rename = "embeddedOrigin", default, skip_serializing_if = "Option::is_none")]
        pub embedded_origin: Option<String>,
        #[serde(rename = "browserContextId", default, skip_serializing_if = "Option::is_none")]
        pub browser_context_id: Option<BrowserContextID>,
    }
    impl SetPermissionParams {
        pub const METHOD: &'static str = "Browser.setPermission";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetPermissionReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GrantPermissionsParams {
        #[serde(rename = "permissions")]
        pub permissions: Vec<PermissionType>,
        #[serde(rename = "origin", default, skip_serializing_if = "Option::is_none")]
        pub origin: Option<String>,
        #[serde(rename = "browserContextId", default, skip_serializing_if = "Option::is_none")]
        pub browser_context_id: Option<BrowserContextID>,
    }
    impl GrantPermissionsParams {
        pub const METHOD: &'static str = "Browser.grantPermissions";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GrantPermissionsReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ResetPermissionsParams {
        #[serde(rename = "browserContextId", default, skip_serializing_if = "Option::is_none")]
        pub browser_context_id: Option<BrowserContextID>,
    }
    impl ResetPermissionsParams {
        pub const METHOD: &'static str = "Browser.resetPermissions";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ResetPermissionsReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDownloadBehaviorParams {
        #[serde(rename = "behavior")]
        pub behavior: String,
        #[serde(rename = "browserContextId", default, skip_serializing_if = "Option::is_none")]
        pub browser_context_id: Option<BrowserContextID>,
        #[serde(rename = "downloadPath", default, skip_serializing_if = "Option::is_none")]
        pub download_path: Option<String>,
        #[serde(rename = "eventsEnabled", default, skip_serializing_if = "Option::is_none")]
        pub events_enabled: Option<bool>,
    }
    impl SetDownloadBehaviorParams {
        pub const METHOD: &'static str = "Browser.setDownloadBehavior";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDownloadBehaviorReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CancelDownloadParams {
        #[serde(rename = "guid")]
        pub guid: String,
        #[serde(rename = "browserContextId", default, skip_serializing_if = "Option::is_none")]
        pub browser_context_id: Option<BrowserContextID>,
    }
    impl CancelDownloadParams {
        pub const METHOD: &'static str = "Browser.cancelDownload";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CancelDownloadReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CloseParams {
    }
    impl CloseParams {
        pub const METHOD: &'static str = "Browser.close";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CloseReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CrashParams {
    }
    impl CrashParams {
        pub const METHOD: &'static str = "Browser.crash";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CrashReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CrashGpuProcessParams {
    }
    impl CrashGpuProcessParams {
        pub const METHOD: &'static str = "Browser.crashGpuProcess";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CrashGpuProcessReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetVersionParams {
    }
    impl GetVersionParams {
        pub const METHOD: &'static str = "Browser.getVersion";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetVersionReturns {
        #[serde(rename = "protocolVersion")]
        pub protocol_version: String,
        #[serde(rename = "product")]
        pub product: String,
        #[serde(rename = "revision")]
        pub revision: String,
        #[serde(rename = "userAgent")]
        pub user_agent: String,
        #[serde(rename = "jsVersion")]
        pub js_version: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetBrowserCommandLineParams {
    }
    impl GetBrowserCommandLineParams {
        pub const METHOD: &'static str = "Browser.getBrowserCommandLine";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetBrowserCommandLineReturns {
        #[serde(rename = "arguments")]
        pub arguments: Vec<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AddMockCameraParams {
        #[serde(rename = "deviceId")]
        pub device_id: String,
    }
    impl AddMockCameraParams {
        pub const METHOD: &'static str = "Browser.addMockCamera";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AddMockCameraReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetHistogramsParams {
        #[serde(rename = "query", default, skip_serializing_if = "Option::is_none")]
        pub query: Option<String>,
        #[serde(rename = "delta", default, skip_serializing_if = "Option::is_none")]
        pub delta: Option<bool>,
    }
    impl GetHistogramsParams {
        pub const METHOD: &'static str = "Browser.getHistograms";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetHistogramsReturns {
        #[serde(rename = "histograms")]
        pub histograms: Vec<Histogram>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetHistogramParams {
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "delta", default, skip_serializing_if = "Option::is_none")]
        pub delta: Option<bool>,
    }
    impl GetHistogramParams {
        pub const METHOD: &'static str = "Browser.getHistogram";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetHistogramReturns {
        #[serde(rename = "histogram")]
        pub histogram: Histogram,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetWindowBoundsParams {
        #[serde(rename = "windowId")]
        pub window_id: WindowID,
    }
    impl GetWindowBoundsParams {
        pub const METHOD: &'static str = "Browser.getWindowBounds";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetWindowBoundsReturns {
        #[serde(rename = "bounds")]
        pub bounds: Bounds,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetWindowForTargetParams {
        #[serde(rename = "targetId", default, skip_serializing_if = "Option::is_none")]
        pub target_id: Option<super::target::TargetID>,
    }
    impl GetWindowForTargetParams {
        pub const METHOD: &'static str = "Browser.getWindowForTarget";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetWindowForTargetReturns {
        #[serde(rename = "windowId")]
        pub window_id: WindowID,
        #[serde(rename = "bounds")]
        pub bounds: Bounds,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetWindowBoundsParams {
        #[serde(rename = "windowId")]
        pub window_id: WindowID,
        #[serde(rename = "bounds")]
        pub bounds: Bounds,
    }
    impl SetWindowBoundsParams {
        pub const METHOD: &'static str = "Browser.setWindowBounds";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetWindowBoundsReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetContentsSizeParams {
        #[serde(rename = "windowId")]
        pub window_id: WindowID,
        #[serde(rename = "width", default, skip_serializing_if = "Option::is_none")]
        pub width: Option<i64>,
        #[serde(rename = "height", default, skip_serializing_if = "Option::is_none")]
        pub height: Option<i64>,
    }
    impl SetContentsSizeParams {
        pub const METHOD: &'static str = "Browser.setContentsSize";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetContentsSizeReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDockTileParams {
        #[serde(rename = "badgeLabel", default, skip_serializing_if = "Option::is_none")]
        pub badge_label: Option<String>,
        #[serde(rename = "image", default, skip_serializing_if = "Option::is_none")]
        pub image: Option<String>,
    }
    impl SetDockTileParams {
        pub const METHOD: &'static str = "Browser.setDockTile";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDockTileReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ExecuteBrowserCommandParams {
        #[serde(rename = "commandId")]
        pub command_id: BrowserCommandId,
    }
    impl ExecuteBrowserCommandParams {
        pub const METHOD: &'static str = "Browser.executeBrowserCommand";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ExecuteBrowserCommandReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AddPrivacySandboxEnrollmentOverrideParams {
        #[serde(rename = "url")]
        pub url: String,
    }
    impl AddPrivacySandboxEnrollmentOverrideParams {
        pub const METHOD: &'static str = "Browser.addPrivacySandboxEnrollmentOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AddPrivacySandboxEnrollmentOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetGlobalPrivacyControlParams {
    }
    impl GetGlobalPrivacyControlParams {
        pub const METHOD: &'static str = "Browser.getGlobalPrivacyControl";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetGlobalPrivacyControlReturns {
        #[serde(rename = "gpc")]
        pub gpc: bool,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetGlobalPrivacyControlParams {
        #[serde(rename = "gpc")]
        pub gpc: bool,
    }
    impl SetGlobalPrivacyControlParams {
        pub const METHOD: &'static str = "Browser.setGlobalPrivacyControl";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetGlobalPrivacyControlReturns {
        #[serde(rename = "gpc")]
        pub gpc: bool,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DownloadWillBeginEvent {
        #[serde(rename = "frameId")]
        pub frame_id: super::page::FrameId,
        #[serde(rename = "guid")]
        pub guid: String,
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "suggestedFilename")]
        pub suggested_filename: String,
    }
    impl DownloadWillBeginEvent {
        pub const METHOD: &'static str = "Browser.downloadWillBegin";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DownloadProgressEvent {
        #[serde(rename = "guid")]
        pub guid: String,
        #[serde(rename = "totalBytes")]
        pub total_bytes: f64,
        #[serde(rename = "receivedBytes")]
        pub received_bytes: f64,
        #[serde(rename = "state")]
        pub state: String,
        #[serde(rename = "filePath", default, skip_serializing_if = "Option::is_none")]
        pub file_path: Option<String>,
    }
    impl DownloadProgressEvent {
        pub const METHOD: &'static str = "Browser.downloadProgress";
    }
}

pub mod dom {
    #![allow(unused_imports)]
    pub type BackendNodeId = i64;
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RGBA {
        #[serde(rename = "r")]
        pub r: i64,
        #[serde(rename = "g")]
        pub g: i64,
        #[serde(rename = "b")]
        pub b: i64,
        #[serde(rename = "a", default, skip_serializing_if = "Option::is_none")]
        pub a: Option<f64>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct Rect {
        #[serde(rename = "x")]
        pub x: f64,
        #[serde(rename = "y")]
        pub y: f64,
        #[serde(rename = "width")]
        pub width: f64,
        #[serde(rename = "height")]
        pub height: f64,
    }
}

pub mod debugger {
    #![allow(unused_imports)]
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SearchMatch {
        #[serde(rename = "lineNumber")]
        pub line_number: f64,
        #[serde(rename = "lineContent")]
        pub line_content: String,
    }
}

pub mod emulation {
    #![allow(unused_imports)]
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SafeAreaInsets {
        #[serde(rename = "top", default, skip_serializing_if = "Option::is_none")]
        pub top: Option<i64>,
        #[serde(rename = "topMax", default, skip_serializing_if = "Option::is_none")]
        pub top_max: Option<i64>,
        #[serde(rename = "left", default, skip_serializing_if = "Option::is_none")]
        pub left: Option<i64>,
        #[serde(rename = "leftMax", default, skip_serializing_if = "Option::is_none")]
        pub left_max: Option<i64>,
        #[serde(rename = "bottom", default, skip_serializing_if = "Option::is_none")]
        pub bottom: Option<i64>,
        #[serde(rename = "bottomMax", default, skip_serializing_if = "Option::is_none")]
        pub bottom_max: Option<i64>,
        #[serde(rename = "right", default, skip_serializing_if = "Option::is_none")]
        pub right: Option<i64>,
        #[serde(rename = "rightMax", default, skip_serializing_if = "Option::is_none")]
        pub right_max: Option<i64>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ScreenOrientation {
        #[serde(rename = "type")]
        pub r#type: String,
        #[serde(rename = "angle")]
        pub angle: i64,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DisplayFeature {
        #[serde(rename = "orientation")]
        pub orientation: String,
        #[serde(rename = "offset")]
        pub offset: i64,
        #[serde(rename = "maskLength")]
        pub mask_length: i64,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DevicePosture {
        #[serde(rename = "type")]
        pub r#type: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct MediaFeature {
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "value")]
        pub value: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum VirtualTimePolicy {
        #[serde(rename = "advance")]
        Advance,
        #[serde(rename = "pause")]
        Pause,
        #[serde(rename = "pauseIfNetworkFetchesPending")]
        PauseIfNetworkFetchesPending,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct UserAgentBrandVersion {
        #[serde(rename = "brand")]
        pub brand: String,
        #[serde(rename = "version")]
        pub version: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct UserAgentMetadata {
        #[serde(rename = "brands", default, skip_serializing_if = "Option::is_none")]
        pub brands: Option<Vec<UserAgentBrandVersion>>,
        #[serde(rename = "fullVersionList", default, skip_serializing_if = "Option::is_none")]
        pub full_version_list: Option<Vec<UserAgentBrandVersion>>,
        #[serde(rename = "fullVersion", default, skip_serializing_if = "Option::is_none")]
        pub full_version: Option<String>,
        #[serde(rename = "platform")]
        pub platform: String,
        #[serde(rename = "platformVersion")]
        pub platform_version: String,
        #[serde(rename = "architecture")]
        pub architecture: String,
        #[serde(rename = "model")]
        pub model: String,
        #[serde(rename = "mobile")]
        pub mobile: bool,
        #[serde(rename = "bitness", default, skip_serializing_if = "Option::is_none")]
        pub bitness: Option<String>,
        #[serde(rename = "wow64", default, skip_serializing_if = "Option::is_none")]
        pub wow64: Option<bool>,
        #[serde(rename = "formFactors", default, skip_serializing_if = "Option::is_none")]
        pub form_factors: Option<Vec<String>>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum SensorType {
        #[serde(rename = "absolute-orientation")]
        AbsoluteOrientation,
        #[serde(rename = "accelerometer")]
        Accelerometer,
        #[serde(rename = "ambient-light")]
        AmbientLight,
        #[serde(rename = "gravity")]
        Gravity,
        #[serde(rename = "gyroscope")]
        Gyroscope,
        #[serde(rename = "linear-acceleration")]
        LinearAcceleration,
        #[serde(rename = "magnetometer")]
        Magnetometer,
        #[serde(rename = "relative-orientation")]
        RelativeOrientation,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SensorMetadata {
        #[serde(rename = "available", default, skip_serializing_if = "Option::is_none")]
        pub available: Option<bool>,
        #[serde(rename = "minimumFrequency", default, skip_serializing_if = "Option::is_none")]
        pub minimum_frequency: Option<f64>,
        #[serde(rename = "maximumFrequency", default, skip_serializing_if = "Option::is_none")]
        pub maximum_frequency: Option<f64>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SensorReadingSingle {
        #[serde(rename = "value")]
        pub value: f64,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SensorReadingXYZ {
        #[serde(rename = "x")]
        pub x: f64,
        #[serde(rename = "y")]
        pub y: f64,
        #[serde(rename = "z")]
        pub z: f64,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SensorReadingQuaternion {
        #[serde(rename = "x")]
        pub x: f64,
        #[serde(rename = "y")]
        pub y: f64,
        #[serde(rename = "z")]
        pub z: f64,
        #[serde(rename = "w")]
        pub w: f64,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SensorReading {
        #[serde(rename = "single", default, skip_serializing_if = "Option::is_none")]
        pub single: Option<SensorReadingSingle>,
        #[serde(rename = "xyz", default, skip_serializing_if = "Option::is_none")]
        pub xyz: Option<SensorReadingXYZ>,
        #[serde(rename = "quaternion", default, skip_serializing_if = "Option::is_none")]
        pub quaternion: Option<SensorReadingQuaternion>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum PressureSource {
        #[serde(rename = "cpu")]
        Cpu,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum PressureState {
        #[serde(rename = "nominal")]
        Nominal,
        #[serde(rename = "fair")]
        Fair,
        #[serde(rename = "serious")]
        Serious,
        #[serde(rename = "critical")]
        Critical,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct PressureMetadata {
        #[serde(rename = "available", default, skip_serializing_if = "Option::is_none")]
        pub available: Option<bool>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct WorkAreaInsets {
        #[serde(rename = "top", default, skip_serializing_if = "Option::is_none")]
        pub top: Option<i64>,
        #[serde(rename = "left", default, skip_serializing_if = "Option::is_none")]
        pub left: Option<i64>,
        #[serde(rename = "bottom", default, skip_serializing_if = "Option::is_none")]
        pub bottom: Option<i64>,
        #[serde(rename = "right", default, skip_serializing_if = "Option::is_none")]
        pub right: Option<i64>,
    }
    pub type ScreenId = String;
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ScreenInfo {
        #[serde(rename = "left")]
        pub left: i64,
        #[serde(rename = "top")]
        pub top: i64,
        #[serde(rename = "width")]
        pub width: i64,
        #[serde(rename = "height")]
        pub height: i64,
        #[serde(rename = "availLeft")]
        pub avail_left: i64,
        #[serde(rename = "availTop")]
        pub avail_top: i64,
        #[serde(rename = "availWidth")]
        pub avail_width: i64,
        #[serde(rename = "availHeight")]
        pub avail_height: i64,
        #[serde(rename = "devicePixelRatio")]
        pub device_pixel_ratio: f64,
        #[serde(rename = "orientation")]
        pub orientation: ScreenOrientation,
        #[serde(rename = "colorDepth")]
        pub color_depth: i64,
        #[serde(rename = "isExtended")]
        pub is_extended: bool,
        #[serde(rename = "isInternal")]
        pub is_internal: bool,
        #[serde(rename = "isPrimary")]
        pub is_primary: bool,
        #[serde(rename = "label")]
        pub label: String,
        #[serde(rename = "id")]
        pub id: ScreenId,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum DisabledImageType {
        #[serde(rename = "avif")]
        Avif,
        #[serde(rename = "jxl")]
        Jxl,
        #[serde(rename = "webp")]
        Webp,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CanEmulateParams {
    }
    impl CanEmulateParams {
        pub const METHOD: &'static str = "Emulation.canEmulate";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CanEmulateReturns {
        #[serde(rename = "result")]
        pub result: bool,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearDeviceMetricsOverrideParams {
    }
    impl ClearDeviceMetricsOverrideParams {
        pub const METHOD: &'static str = "Emulation.clearDeviceMetricsOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearDeviceMetricsOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearGeolocationOverrideParams {
    }
    impl ClearGeolocationOverrideParams {
        pub const METHOD: &'static str = "Emulation.clearGeolocationOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearGeolocationOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ResetPageScaleFactorParams {
    }
    impl ResetPageScaleFactorParams {
        pub const METHOD: &'static str = "Emulation.resetPageScaleFactor";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ResetPageScaleFactorReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetFocusEmulationEnabledParams {
        #[serde(rename = "enabled")]
        pub enabled: bool,
    }
    impl SetFocusEmulationEnabledParams {
        pub const METHOD: &'static str = "Emulation.setFocusEmulationEnabled";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetFocusEmulationEnabledReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetAutoDarkModeOverrideParams {
        #[serde(rename = "enabled", default, skip_serializing_if = "Option::is_none")]
        pub enabled: Option<bool>,
    }
    impl SetAutoDarkModeOverrideParams {
        pub const METHOD: &'static str = "Emulation.setAutoDarkModeOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetAutoDarkModeOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetCPUThrottlingRateParams {
        #[serde(rename = "rate")]
        pub rate: f64,
    }
    impl SetCPUThrottlingRateParams {
        pub const METHOD: &'static str = "Emulation.setCPUThrottlingRate";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetCPUThrottlingRateReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDefaultBackgroundColorOverrideParams {
        #[serde(rename = "color", default, skip_serializing_if = "Option::is_none")]
        pub color: Option<super::dom::RGBA>,
    }
    impl SetDefaultBackgroundColorOverrideParams {
        pub const METHOD: &'static str = "Emulation.setDefaultBackgroundColorOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDefaultBackgroundColorOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetSafeAreaInsetsOverrideParams {
        #[serde(rename = "insets")]
        pub insets: SafeAreaInsets,
    }
    impl SetSafeAreaInsetsOverrideParams {
        pub const METHOD: &'static str = "Emulation.setSafeAreaInsetsOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetSafeAreaInsetsOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetVirtualKeyboardGeometryOverrideParams {
        #[serde(rename = "keyboardRect", default, skip_serializing_if = "Option::is_none")]
        pub keyboard_rect: Option<super::dom::Rect>,
    }
    impl SetVirtualKeyboardGeometryOverrideParams {
        pub const METHOD: &'static str = "Emulation.setVirtualKeyboardGeometryOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetVirtualKeyboardGeometryOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDeviceMetricsOverrideParams {
        #[serde(rename = "width")]
        pub width: i64,
        #[serde(rename = "height")]
        pub height: i64,
        #[serde(rename = "deviceScaleFactor")]
        pub device_scale_factor: f64,
        #[serde(rename = "mobile")]
        pub mobile: bool,
        #[serde(rename = "scale", default, skip_serializing_if = "Option::is_none")]
        pub scale: Option<f64>,
        #[serde(rename = "screenWidth", default, skip_serializing_if = "Option::is_none")]
        pub screen_width: Option<i64>,
        #[serde(rename = "screenHeight", default, skip_serializing_if = "Option::is_none")]
        pub screen_height: Option<i64>,
        #[serde(rename = "positionX", default, skip_serializing_if = "Option::is_none")]
        pub position_x: Option<i64>,
        #[serde(rename = "positionY", default, skip_serializing_if = "Option::is_none")]
        pub position_y: Option<i64>,
        #[serde(rename = "dontSetVisibleSize", default, skip_serializing_if = "Option::is_none")]
        pub dont_set_visible_size: Option<bool>,
        #[serde(rename = "screenOrientation", default, skip_serializing_if = "Option::is_none")]
        pub screen_orientation: Option<ScreenOrientation>,
        #[serde(rename = "viewport", default, skip_serializing_if = "Option::is_none")]
        pub viewport: Option<super::page::Viewport>,
        #[serde(rename = "displayFeature", default, skip_serializing_if = "Option::is_none")]
        pub display_feature: Option<DisplayFeature>,
        #[serde(rename = "devicePosture", default, skip_serializing_if = "Option::is_none")]
        pub device_posture: Option<DevicePosture>,
        #[serde(rename = "scrollbarType", default, skip_serializing_if = "Option::is_none")]
        pub scrollbar_type: Option<String>,
        #[serde(rename = "screenOrientationLockEmulation", default, skip_serializing_if = "Option::is_none")]
        pub screen_orientation_lock_emulation: Option<bool>,
        #[serde(rename = "viewportMeta", default, skip_serializing_if = "Option::is_none")]
        pub viewport_meta: Option<String>,
        #[serde(rename = "textLayoutMode", default, skip_serializing_if = "Option::is_none")]
        pub text_layout_mode: Option<String>,
    }
    impl SetDeviceMetricsOverrideParams {
        pub const METHOD: &'static str = "Emulation.setDeviceMetricsOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDeviceMetricsOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDevicePostureOverrideParams {
        #[serde(rename = "posture")]
        pub posture: DevicePosture,
    }
    impl SetDevicePostureOverrideParams {
        pub const METHOD: &'static str = "Emulation.setDevicePostureOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDevicePostureOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearDevicePostureOverrideParams {
    }
    impl ClearDevicePostureOverrideParams {
        pub const METHOD: &'static str = "Emulation.clearDevicePostureOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearDevicePostureOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDisplayFeaturesOverrideParams {
        #[serde(rename = "features")]
        pub features: Vec<DisplayFeature>,
    }
    impl SetDisplayFeaturesOverrideParams {
        pub const METHOD: &'static str = "Emulation.setDisplayFeaturesOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDisplayFeaturesOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearDisplayFeaturesOverrideParams {
    }
    impl ClearDisplayFeaturesOverrideParams {
        pub const METHOD: &'static str = "Emulation.clearDisplayFeaturesOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearDisplayFeaturesOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetScrollbarsHiddenParams {
        #[serde(rename = "hidden")]
        pub hidden: bool,
    }
    impl SetScrollbarsHiddenParams {
        pub const METHOD: &'static str = "Emulation.setScrollbarsHidden";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetScrollbarsHiddenReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDocumentCookieDisabledParams {
        #[serde(rename = "disabled")]
        pub disabled: bool,
    }
    impl SetDocumentCookieDisabledParams {
        pub const METHOD: &'static str = "Emulation.setDocumentCookieDisabled";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDocumentCookieDisabledReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetEmitTouchEventsForMouseParams {
        #[serde(rename = "enabled")]
        pub enabled: bool,
        #[serde(rename = "configuration", default, skip_serializing_if = "Option::is_none")]
        pub configuration: Option<String>,
    }
    impl SetEmitTouchEventsForMouseParams {
        pub const METHOD: &'static str = "Emulation.setEmitTouchEventsForMouse";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetEmitTouchEventsForMouseReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetEmulatedMediaParams {
        #[serde(rename = "media", default, skip_serializing_if = "Option::is_none")]
        pub media: Option<String>,
        #[serde(rename = "features", default, skip_serializing_if = "Option::is_none")]
        pub features: Option<Vec<MediaFeature>>,
    }
    impl SetEmulatedMediaParams {
        pub const METHOD: &'static str = "Emulation.setEmulatedMedia";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetEmulatedMediaReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetEmulatedVisionDeficiencyParams {
        #[serde(rename = "type")]
        pub r#type: String,
    }
    impl SetEmulatedVisionDeficiencyParams {
        pub const METHOD: &'static str = "Emulation.setEmulatedVisionDeficiency";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetEmulatedVisionDeficiencyReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetEmulatedOSTextScaleParams {
        #[serde(rename = "scale", default, skip_serializing_if = "Option::is_none")]
        pub scale: Option<f64>,
    }
    impl SetEmulatedOSTextScaleParams {
        pub const METHOD: &'static str = "Emulation.setEmulatedOSTextScale";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetEmulatedOSTextScaleReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetGeolocationOverrideParams {
        #[serde(rename = "latitude", default, skip_serializing_if = "Option::is_none")]
        pub latitude: Option<f64>,
        #[serde(rename = "longitude", default, skip_serializing_if = "Option::is_none")]
        pub longitude: Option<f64>,
        #[serde(rename = "accuracy", default, skip_serializing_if = "Option::is_none")]
        pub accuracy: Option<f64>,
        #[serde(rename = "altitude", default, skip_serializing_if = "Option::is_none")]
        pub altitude: Option<f64>,
        #[serde(rename = "altitudeAccuracy", default, skip_serializing_if = "Option::is_none")]
        pub altitude_accuracy: Option<f64>,
        #[serde(rename = "heading", default, skip_serializing_if = "Option::is_none")]
        pub heading: Option<f64>,
        #[serde(rename = "speed", default, skip_serializing_if = "Option::is_none")]
        pub speed: Option<f64>,
    }
    impl SetGeolocationOverrideParams {
        pub const METHOD: &'static str = "Emulation.setGeolocationOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetGeolocationOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetOverriddenSensorInformationParams {
        #[serde(rename = "type")]
        pub r#type: SensorType,
    }
    impl GetOverriddenSensorInformationParams {
        pub const METHOD: &'static str = "Emulation.getOverriddenSensorInformation";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetOverriddenSensorInformationReturns {
        #[serde(rename = "requestedSamplingFrequency")]
        pub requested_sampling_frequency: f64,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetSensorOverrideEnabledParams {
        #[serde(rename = "enabled")]
        pub enabled: bool,
        #[serde(rename = "type")]
        pub r#type: SensorType,
        #[serde(rename = "metadata", default, skip_serializing_if = "Option::is_none")]
        pub metadata: Option<SensorMetadata>,
    }
    impl SetSensorOverrideEnabledParams {
        pub const METHOD: &'static str = "Emulation.setSensorOverrideEnabled";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetSensorOverrideEnabledReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetSensorOverrideReadingsParams {
        #[serde(rename = "type")]
        pub r#type: SensorType,
        #[serde(rename = "reading")]
        pub reading: SensorReading,
    }
    impl SetSensorOverrideReadingsParams {
        pub const METHOD: &'static str = "Emulation.setSensorOverrideReadings";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetSensorOverrideReadingsReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetPressureSourceOverrideEnabledParams {
        #[serde(rename = "enabled")]
        pub enabled: bool,
        #[serde(rename = "source")]
        pub source: PressureSource,
        #[serde(rename = "metadata", default, skip_serializing_if = "Option::is_none")]
        pub metadata: Option<PressureMetadata>,
    }
    impl SetPressureSourceOverrideEnabledParams {
        pub const METHOD: &'static str = "Emulation.setPressureSourceOverrideEnabled";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetPressureSourceOverrideEnabledReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetPressureStateOverrideParams {
        #[serde(rename = "source")]
        pub source: PressureSource,
        #[serde(rename = "state")]
        pub state: PressureState,
    }
    impl SetPressureStateOverrideParams {
        pub const METHOD: &'static str = "Emulation.setPressureStateOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetPressureStateOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetIdleOverrideParams {
        #[serde(rename = "isUserActive")]
        pub is_user_active: bool,
        #[serde(rename = "isScreenUnlocked")]
        pub is_screen_unlocked: bool,
    }
    impl SetIdleOverrideParams {
        pub const METHOD: &'static str = "Emulation.setIdleOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetIdleOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearIdleOverrideParams {
    }
    impl ClearIdleOverrideParams {
        pub const METHOD: &'static str = "Emulation.clearIdleOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearIdleOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetNavigatorOverridesParams {
        #[serde(rename = "platform")]
        pub platform: String,
    }
    impl SetNavigatorOverridesParams {
        pub const METHOD: &'static str = "Emulation.setNavigatorOverrides";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetNavigatorOverridesReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetPageScaleFactorParams {
        #[serde(rename = "pageScaleFactor")]
        pub page_scale_factor: f64,
    }
    impl SetPageScaleFactorParams {
        pub const METHOD: &'static str = "Emulation.setPageScaleFactor";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetPageScaleFactorReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetScriptExecutionDisabledParams {
        #[serde(rename = "value")]
        pub value: bool,
    }
    impl SetScriptExecutionDisabledParams {
        pub const METHOD: &'static str = "Emulation.setScriptExecutionDisabled";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetScriptExecutionDisabledReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetTouchEmulationEnabledParams {
        #[serde(rename = "enabled")]
        pub enabled: bool,
        #[serde(rename = "maxTouchPoints", default, skip_serializing_if = "Option::is_none")]
        pub max_touch_points: Option<i64>,
    }
    impl SetTouchEmulationEnabledParams {
        pub const METHOD: &'static str = "Emulation.setTouchEmulationEnabled";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetTouchEmulationEnabledReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetVirtualTimePolicyParams {
        #[serde(rename = "policy")]
        pub policy: VirtualTimePolicy,
        #[serde(rename = "budget", default, skip_serializing_if = "Option::is_none")]
        pub budget: Option<f64>,
        #[serde(rename = "maxVirtualTimeTaskStarvationCount", default, skip_serializing_if = "Option::is_none")]
        pub max_virtual_time_task_starvation_count: Option<i64>,
        #[serde(rename = "initialVirtualTime", default, skip_serializing_if = "Option::is_none")]
        pub initial_virtual_time: Option<super::network::TimeSinceEpoch>,
    }
    impl SetVirtualTimePolicyParams {
        pub const METHOD: &'static str = "Emulation.setVirtualTimePolicy";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetVirtualTimePolicyReturns {
        #[serde(rename = "virtualTimeTicksBase")]
        pub virtual_time_ticks_base: f64,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetLocaleOverrideParams {
        #[serde(rename = "locale", default, skip_serializing_if = "Option::is_none")]
        pub locale: Option<String>,
    }
    impl SetLocaleOverrideParams {
        pub const METHOD: &'static str = "Emulation.setLocaleOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetLocaleOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetTimezoneOverrideParams {
        #[serde(rename = "timezoneId")]
        pub timezone_id: String,
    }
    impl SetTimezoneOverrideParams {
        pub const METHOD: &'static str = "Emulation.setTimezoneOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetTimezoneOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetVisibleSizeParams {
        #[serde(rename = "width")]
        pub width: i64,
        #[serde(rename = "height")]
        pub height: i64,
    }
    impl SetVisibleSizeParams {
        pub const METHOD: &'static str = "Emulation.setVisibleSize";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetVisibleSizeReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDisabledImageTypesParams {
        #[serde(rename = "imageTypes")]
        pub image_types: Vec<DisabledImageType>,
    }
    impl SetDisabledImageTypesParams {
        pub const METHOD: &'static str = "Emulation.setDisabledImageTypes";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDisabledImageTypesReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDataSaverOverrideParams {
        #[serde(rename = "dataSaverEnabled", default, skip_serializing_if = "Option::is_none")]
        pub data_saver_enabled: Option<bool>,
    }
    impl SetDataSaverOverrideParams {
        pub const METHOD: &'static str = "Emulation.setDataSaverOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDataSaverOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetHardwareConcurrencyOverrideParams {
        #[serde(rename = "hardwareConcurrency")]
        pub hardware_concurrency: i64,
    }
    impl SetHardwareConcurrencyOverrideParams {
        pub const METHOD: &'static str = "Emulation.setHardwareConcurrencyOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetHardwareConcurrencyOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetCPUPerformanceOverrideParams {
        #[serde(rename = "performanceTier", default, skip_serializing_if = "Option::is_none")]
        pub performance_tier: Option<String>,
    }
    impl SetCPUPerformanceOverrideParams {
        pub const METHOD: &'static str = "Emulation.setCPUPerformanceOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetCPUPerformanceOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetUserAgentOverrideParams {
        #[serde(rename = "userAgent")]
        pub user_agent: String,
        #[serde(rename = "acceptLanguage", default, skip_serializing_if = "Option::is_none")]
        pub accept_language: Option<String>,
        #[serde(rename = "platform", default, skip_serializing_if = "Option::is_none")]
        pub platform: Option<String>,
        #[serde(rename = "userAgentMetadata", default, skip_serializing_if = "Option::is_none")]
        pub user_agent_metadata: Option<UserAgentMetadata>,
    }
    impl SetUserAgentOverrideParams {
        pub const METHOD: &'static str = "Emulation.setUserAgentOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetUserAgentOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetAutomationOverrideParams {
        #[serde(rename = "enabled")]
        pub enabled: bool,
    }
    impl SetAutomationOverrideParams {
        pub const METHOD: &'static str = "Emulation.setAutomationOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetAutomationOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetSmallViewportHeightDifferenceOverrideParams {
        #[serde(rename = "difference")]
        pub difference: i64,
    }
    impl SetSmallViewportHeightDifferenceOverrideParams {
        pub const METHOD: &'static str = "Emulation.setSmallViewportHeightDifferenceOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetSmallViewportHeightDifferenceOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetScreenInfosParams {
    }
    impl GetScreenInfosParams {
        pub const METHOD: &'static str = "Emulation.getScreenInfos";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetScreenInfosReturns {
        #[serde(rename = "screenInfos")]
        pub screen_infos: Vec<ScreenInfo>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AddScreenParams {
        #[serde(rename = "left")]
        pub left: i64,
        #[serde(rename = "top")]
        pub top: i64,
        #[serde(rename = "width")]
        pub width: i64,
        #[serde(rename = "height")]
        pub height: i64,
        #[serde(rename = "workAreaInsets", default, skip_serializing_if = "Option::is_none")]
        pub work_area_insets: Option<WorkAreaInsets>,
        #[serde(rename = "devicePixelRatio", default, skip_serializing_if = "Option::is_none")]
        pub device_pixel_ratio: Option<f64>,
        #[serde(rename = "rotation", default, skip_serializing_if = "Option::is_none")]
        pub rotation: Option<i64>,
        #[serde(rename = "colorDepth", default, skip_serializing_if = "Option::is_none")]
        pub color_depth: Option<i64>,
        #[serde(rename = "label", default, skip_serializing_if = "Option::is_none")]
        pub label: Option<String>,
        #[serde(rename = "isInternal", default, skip_serializing_if = "Option::is_none")]
        pub is_internal: Option<bool>,
    }
    impl AddScreenParams {
        pub const METHOD: &'static str = "Emulation.addScreen";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AddScreenReturns {
        #[serde(rename = "screenInfo")]
        pub screen_info: ScreenInfo,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct UpdateScreenParams {
        #[serde(rename = "screenId")]
        pub screen_id: ScreenId,
        #[serde(rename = "left", default, skip_serializing_if = "Option::is_none")]
        pub left: Option<i64>,
        #[serde(rename = "top", default, skip_serializing_if = "Option::is_none")]
        pub top: Option<i64>,
        #[serde(rename = "width", default, skip_serializing_if = "Option::is_none")]
        pub width: Option<i64>,
        #[serde(rename = "height", default, skip_serializing_if = "Option::is_none")]
        pub height: Option<i64>,
        #[serde(rename = "workAreaInsets", default, skip_serializing_if = "Option::is_none")]
        pub work_area_insets: Option<WorkAreaInsets>,
        #[serde(rename = "devicePixelRatio", default, skip_serializing_if = "Option::is_none")]
        pub device_pixel_ratio: Option<f64>,
        #[serde(rename = "rotation", default, skip_serializing_if = "Option::is_none")]
        pub rotation: Option<i64>,
        #[serde(rename = "colorDepth", default, skip_serializing_if = "Option::is_none")]
        pub color_depth: Option<i64>,
        #[serde(rename = "label", default, skip_serializing_if = "Option::is_none")]
        pub label: Option<String>,
        #[serde(rename = "isInternal", default, skip_serializing_if = "Option::is_none")]
        pub is_internal: Option<bool>,
    }
    impl UpdateScreenParams {
        pub const METHOD: &'static str = "Emulation.updateScreen";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct UpdateScreenReturns {
        #[serde(rename = "screenInfo")]
        pub screen_info: ScreenInfo,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RemoveScreenParams {
        #[serde(rename = "screenId")]
        pub screen_id: ScreenId,
    }
    impl RemoveScreenParams {
        pub const METHOD: &'static str = "Emulation.removeScreen";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RemoveScreenReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetPrimaryScreenParams {
        #[serde(rename = "screenId")]
        pub screen_id: ScreenId,
    }
    impl SetPrimaryScreenParams {
        pub const METHOD: &'static str = "Emulation.setPrimaryScreen";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetPrimaryScreenReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct VirtualTimeBudgetExpiredEvent {
    }
    impl VirtualTimeBudgetExpiredEvent {
        pub const METHOD: &'static str = "Emulation.virtualTimeBudgetExpired";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ScreenOrientationLockChangedEvent {
        #[serde(rename = "locked")]
        pub locked: bool,
        #[serde(rename = "orientation", default, skip_serializing_if = "Option::is_none")]
        pub orientation: Option<ScreenOrientation>,
    }
    impl ScreenOrientationLockChangedEvent {
        pub const METHOD: &'static str = "Emulation.screenOrientationLockChanged";
    }
}

pub mod io {
    #![allow(unused_imports)]
    pub type StreamHandle = String;
}

pub mod input {
    #![allow(unused_imports)]
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct TouchPoint {
        #[serde(rename = "x")]
        pub x: f64,
        #[serde(rename = "y")]
        pub y: f64,
        #[serde(rename = "radiusX", default, skip_serializing_if = "Option::is_none")]
        pub radius_x: Option<f64>,
        #[serde(rename = "radiusY", default, skip_serializing_if = "Option::is_none")]
        pub radius_y: Option<f64>,
        #[serde(rename = "rotationAngle", default, skip_serializing_if = "Option::is_none")]
        pub rotation_angle: Option<f64>,
        #[serde(rename = "force", default, skip_serializing_if = "Option::is_none")]
        pub force: Option<f64>,
        #[serde(rename = "tangentialPressure", default, skip_serializing_if = "Option::is_none")]
        pub tangential_pressure: Option<f64>,
        #[serde(rename = "tiltX", default, skip_serializing_if = "Option::is_none")]
        pub tilt_x: Option<f64>,
        #[serde(rename = "tiltY", default, skip_serializing_if = "Option::is_none")]
        pub tilt_y: Option<f64>,
        #[serde(rename = "twist", default, skip_serializing_if = "Option::is_none")]
        pub twist: Option<i64>,
        #[serde(rename = "id", default, skip_serializing_if = "Option::is_none")]
        pub id: Option<f64>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum GestureSourceType {
        #[serde(rename = "default")]
        Default,
        #[serde(rename = "touch")]
        Touch,
        #[serde(rename = "mouse")]
        Mouse,
    }
    pub type MouseButton = String;
    pub type TimeSinceEpoch = f64;
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DragDataItem {
        #[serde(rename = "mimeType")]
        pub mime_type: String,
        #[serde(rename = "data")]
        pub data: String,
        #[serde(rename = "title", default, skip_serializing_if = "Option::is_none")]
        pub title: Option<String>,
        #[serde(rename = "baseURL", default, skip_serializing_if = "Option::is_none")]
        pub base_url: Option<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DragData {
        #[serde(rename = "items")]
        pub items: Vec<DragDataItem>,
        #[serde(rename = "files", default, skip_serializing_if = "Option::is_none")]
        pub files: Option<Vec<String>>,
        #[serde(rename = "dragOperationsMask")]
        pub drag_operations_mask: i64,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DispatchDragEventParams {
        #[serde(rename = "type")]
        pub r#type: String,
        #[serde(rename = "x")]
        pub x: f64,
        #[serde(rename = "y")]
        pub y: f64,
        #[serde(rename = "data")]
        pub data: DragData,
        #[serde(rename = "modifiers", default, skip_serializing_if = "Option::is_none")]
        pub modifiers: Option<i64>,
    }
    impl DispatchDragEventParams {
        pub const METHOD: &'static str = "Input.dispatchDragEvent";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DispatchDragEventReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DispatchKeyEventParams {
        #[serde(rename = "type")]
        pub r#type: String,
        #[serde(rename = "modifiers", default, skip_serializing_if = "Option::is_none")]
        pub modifiers: Option<i64>,
        #[serde(rename = "timestamp", default, skip_serializing_if = "Option::is_none")]
        pub timestamp: Option<TimeSinceEpoch>,
        #[serde(rename = "text", default, skip_serializing_if = "Option::is_none")]
        pub text: Option<String>,
        #[serde(rename = "unmodifiedText", default, skip_serializing_if = "Option::is_none")]
        pub unmodified_text: Option<String>,
        #[serde(rename = "keyIdentifier", default, skip_serializing_if = "Option::is_none")]
        pub key_identifier: Option<String>,
        #[serde(rename = "code", default, skip_serializing_if = "Option::is_none")]
        pub code: Option<String>,
        #[serde(rename = "key", default, skip_serializing_if = "Option::is_none")]
        pub key: Option<String>,
        #[serde(rename = "windowsVirtualKeyCode", default, skip_serializing_if = "Option::is_none")]
        pub windows_virtual_key_code: Option<i64>,
        #[serde(rename = "nativeVirtualKeyCode", default, skip_serializing_if = "Option::is_none")]
        pub native_virtual_key_code: Option<i64>,
        #[serde(rename = "autoRepeat", default, skip_serializing_if = "Option::is_none")]
        pub auto_repeat: Option<bool>,
        #[serde(rename = "isKeypad", default, skip_serializing_if = "Option::is_none")]
        pub is_keypad: Option<bool>,
        #[serde(rename = "isSystemKey", default, skip_serializing_if = "Option::is_none")]
        pub is_system_key: Option<bool>,
        #[serde(rename = "location", default, skip_serializing_if = "Option::is_none")]
        pub location: Option<i64>,
        #[serde(rename = "commands", default, skip_serializing_if = "Option::is_none")]
        pub commands: Option<Vec<String>>,
    }
    impl DispatchKeyEventParams {
        pub const METHOD: &'static str = "Input.dispatchKeyEvent";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DispatchKeyEventReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct InsertTextParams {
        #[serde(rename = "text")]
        pub text: String,
    }
    impl InsertTextParams {
        pub const METHOD: &'static str = "Input.insertText";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct InsertTextReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ImeSetCompositionParams {
        #[serde(rename = "text")]
        pub text: String,
        #[serde(rename = "selectionStart")]
        pub selection_start: i64,
        #[serde(rename = "selectionEnd")]
        pub selection_end: i64,
        #[serde(rename = "replacementStart", default, skip_serializing_if = "Option::is_none")]
        pub replacement_start: Option<i64>,
        #[serde(rename = "replacementEnd", default, skip_serializing_if = "Option::is_none")]
        pub replacement_end: Option<i64>,
    }
    impl ImeSetCompositionParams {
        pub const METHOD: &'static str = "Input.imeSetComposition";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ImeSetCompositionReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DispatchMouseEventParams {
        #[serde(rename = "type")]
        pub r#type: String,
        #[serde(rename = "x")]
        pub x: f64,
        #[serde(rename = "y")]
        pub y: f64,
        #[serde(rename = "modifiers", default, skip_serializing_if = "Option::is_none")]
        pub modifiers: Option<i64>,
        #[serde(rename = "timestamp", default, skip_serializing_if = "Option::is_none")]
        pub timestamp: Option<TimeSinceEpoch>,
        #[serde(rename = "button", default, skip_serializing_if = "Option::is_none")]
        pub button: Option<MouseButton>,
        #[serde(rename = "buttons", default, skip_serializing_if = "Option::is_none")]
        pub buttons: Option<i64>,
        #[serde(rename = "clickCount", default, skip_serializing_if = "Option::is_none")]
        pub click_count: Option<i64>,
        #[serde(rename = "force", default, skip_serializing_if = "Option::is_none")]
        pub force: Option<f64>,
        #[serde(rename = "tangentialPressure", default, skip_serializing_if = "Option::is_none")]
        pub tangential_pressure: Option<f64>,
        #[serde(rename = "tiltX", default, skip_serializing_if = "Option::is_none")]
        pub tilt_x: Option<f64>,
        #[serde(rename = "tiltY", default, skip_serializing_if = "Option::is_none")]
        pub tilt_y: Option<f64>,
        #[serde(rename = "twist", default, skip_serializing_if = "Option::is_none")]
        pub twist: Option<i64>,
        #[serde(rename = "deltaX", default, skip_serializing_if = "Option::is_none")]
        pub delta_x: Option<f64>,
        #[serde(rename = "deltaY", default, skip_serializing_if = "Option::is_none")]
        pub delta_y: Option<f64>,
        #[serde(rename = "pointerType", default, skip_serializing_if = "Option::is_none")]
        pub pointer_type: Option<String>,
    }
    impl DispatchMouseEventParams {
        pub const METHOD: &'static str = "Input.dispatchMouseEvent";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DispatchMouseEventReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DispatchTouchEventParams {
        #[serde(rename = "type")]
        pub r#type: String,
        #[serde(rename = "touchPoints")]
        pub touch_points: Vec<TouchPoint>,
        #[serde(rename = "modifiers", default, skip_serializing_if = "Option::is_none")]
        pub modifiers: Option<i64>,
        #[serde(rename = "timestamp", default, skip_serializing_if = "Option::is_none")]
        pub timestamp: Option<TimeSinceEpoch>,
    }
    impl DispatchTouchEventParams {
        pub const METHOD: &'static str = "Input.dispatchTouchEvent";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DispatchTouchEventReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CancelDraggingParams {
    }
    impl CancelDraggingParams {
        pub const METHOD: &'static str = "Input.cancelDragging";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CancelDraggingReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EmulateTouchFromMouseEventParams {
        #[serde(rename = "type")]
        pub r#type: String,
        #[serde(rename = "x")]
        pub x: i64,
        #[serde(rename = "y")]
        pub y: i64,
        #[serde(rename = "button")]
        pub button: MouseButton,
        #[serde(rename = "timestamp", default, skip_serializing_if = "Option::is_none")]
        pub timestamp: Option<TimeSinceEpoch>,
        #[serde(rename = "deltaX", default, skip_serializing_if = "Option::is_none")]
        pub delta_x: Option<f64>,
        #[serde(rename = "deltaY", default, skip_serializing_if = "Option::is_none")]
        pub delta_y: Option<f64>,
        #[serde(rename = "modifiers", default, skip_serializing_if = "Option::is_none")]
        pub modifiers: Option<i64>,
        #[serde(rename = "clickCount", default, skip_serializing_if = "Option::is_none")]
        pub click_count: Option<i64>,
    }
    impl EmulateTouchFromMouseEventParams {
        pub const METHOD: &'static str = "Input.emulateTouchFromMouseEvent";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EmulateTouchFromMouseEventReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetIgnoreInputEventsParams {
        #[serde(rename = "ignore")]
        pub ignore: bool,
    }
    impl SetIgnoreInputEventsParams {
        pub const METHOD: &'static str = "Input.setIgnoreInputEvents";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetIgnoreInputEventsReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetInterceptDragsParams {
        #[serde(rename = "enabled")]
        pub enabled: bool,
    }
    impl SetInterceptDragsParams {
        pub const METHOD: &'static str = "Input.setInterceptDrags";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetInterceptDragsReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SynthesizePinchGestureParams {
        #[serde(rename = "x")]
        pub x: f64,
        #[serde(rename = "y")]
        pub y: f64,
        #[serde(rename = "scaleFactor")]
        pub scale_factor: f64,
        #[serde(rename = "relativeSpeed", default, skip_serializing_if = "Option::is_none")]
        pub relative_speed: Option<i64>,
        #[serde(rename = "gestureSourceType", default, skip_serializing_if = "Option::is_none")]
        pub gesture_source_type: Option<GestureSourceType>,
    }
    impl SynthesizePinchGestureParams {
        pub const METHOD: &'static str = "Input.synthesizePinchGesture";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SynthesizePinchGestureReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SynthesizeScrollGestureParams {
        #[serde(rename = "x")]
        pub x: f64,
        #[serde(rename = "y")]
        pub y: f64,
        #[serde(rename = "xDistance", default, skip_serializing_if = "Option::is_none")]
        pub x_distance: Option<f64>,
        #[serde(rename = "yDistance", default, skip_serializing_if = "Option::is_none")]
        pub y_distance: Option<f64>,
        #[serde(rename = "xOverscroll", default, skip_serializing_if = "Option::is_none")]
        pub x_overscroll: Option<f64>,
        #[serde(rename = "yOverscroll", default, skip_serializing_if = "Option::is_none")]
        pub y_overscroll: Option<f64>,
        #[serde(rename = "preventFling", default, skip_serializing_if = "Option::is_none")]
        pub prevent_fling: Option<bool>,
        #[serde(rename = "speed", default, skip_serializing_if = "Option::is_none")]
        pub speed: Option<i64>,
        #[serde(rename = "gestureSourceType", default, skip_serializing_if = "Option::is_none")]
        pub gesture_source_type: Option<GestureSourceType>,
        #[serde(rename = "repeatCount", default, skip_serializing_if = "Option::is_none")]
        pub repeat_count: Option<i64>,
        #[serde(rename = "repeatDelayMs", default, skip_serializing_if = "Option::is_none")]
        pub repeat_delay_ms: Option<i64>,
        #[serde(rename = "interactionMarkerName", default, skip_serializing_if = "Option::is_none")]
        pub interaction_marker_name: Option<String>,
    }
    impl SynthesizeScrollGestureParams {
        pub const METHOD: &'static str = "Input.synthesizeScrollGesture";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SynthesizeScrollGestureReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SynthesizeTapGestureParams {
        #[serde(rename = "x")]
        pub x: f64,
        #[serde(rename = "y")]
        pub y: f64,
        #[serde(rename = "duration", default, skip_serializing_if = "Option::is_none")]
        pub duration: Option<i64>,
        #[serde(rename = "tapCount", default, skip_serializing_if = "Option::is_none")]
        pub tap_count: Option<i64>,
        #[serde(rename = "gestureSourceType", default, skip_serializing_if = "Option::is_none")]
        pub gesture_source_type: Option<GestureSourceType>,
    }
    impl SynthesizeTapGestureParams {
        pub const METHOD: &'static str = "Input.synthesizeTapGesture";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SynthesizeTapGestureReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DragInterceptedEvent {
        #[serde(rename = "data")]
        pub data: DragData,
    }
    impl DragInterceptedEvent {
        pub const METHOD: &'static str = "Input.dragIntercepted";
    }
}

pub mod network {
    #![allow(unused_imports)]
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum ResourceType {
        #[serde(rename = "Document")]
        Document,
        #[serde(rename = "Stylesheet")]
        Stylesheet,
        #[serde(rename = "Image")]
        Image,
        #[serde(rename = "Media")]
        Media,
        #[serde(rename = "Font")]
        Font,
        #[serde(rename = "Script")]
        Script,
        #[serde(rename = "TextTrack")]
        TextTrack,
        #[serde(rename = "XHR")]
        XHR,
        #[serde(rename = "Fetch")]
        Fetch,
        #[serde(rename = "Prefetch")]
        Prefetch,
        #[serde(rename = "EventSource")]
        EventSource,
        #[serde(rename = "WebSocket")]
        WebSocket,
        #[serde(rename = "Manifest")]
        Manifest,
        #[serde(rename = "SignedExchange")]
        SignedExchange,
        #[serde(rename = "Ping")]
        Ping,
        #[serde(rename = "CSPViolationReport")]
        CSPViolationReport,
        #[serde(rename = "Preflight")]
        Preflight,
        #[serde(rename = "FedCM")]
        FedCM,
        #[serde(rename = "Other")]
        Other,
    }
    pub type LoaderId = String;
    pub type RequestId = String;
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum ErrorReason {
        #[serde(rename = "Failed")]
        Failed,
        #[serde(rename = "Aborted")]
        Aborted,
        #[serde(rename = "TimedOut")]
        TimedOut,
        #[serde(rename = "AccessDenied")]
        AccessDenied,
        #[serde(rename = "ConnectionClosed")]
        ConnectionClosed,
        #[serde(rename = "ConnectionReset")]
        ConnectionReset,
        #[serde(rename = "ConnectionRefused")]
        ConnectionRefused,
        #[serde(rename = "ConnectionAborted")]
        ConnectionAborted,
        #[serde(rename = "ConnectionFailed")]
        ConnectionFailed,
        #[serde(rename = "NameNotResolved")]
        NameNotResolved,
        #[serde(rename = "InternetDisconnected")]
        InternetDisconnected,
        #[serde(rename = "AddressUnreachable")]
        AddressUnreachable,
        #[serde(rename = "BlockedByClient")]
        BlockedByClient,
        #[serde(rename = "BlockedByResponse")]
        BlockedByResponse,
    }
    pub type TimeSinceEpoch = f64;
    pub type MonotonicTime = f64;
    pub type Headers = serde_json::Value;
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum ConnectionType {
        #[serde(rename = "none")]
        None,
        #[serde(rename = "cellular2g")]
        Cellular2g,
        #[serde(rename = "cellular3g")]
        Cellular3g,
        #[serde(rename = "cellular4g")]
        Cellular4g,
        #[serde(rename = "bluetooth")]
        Bluetooth,
        #[serde(rename = "ethernet")]
        Ethernet,
        #[serde(rename = "wifi")]
        Wifi,
        #[serde(rename = "wimax")]
        Wimax,
        #[serde(rename = "other")]
        Other,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum CookieSameSite {
        #[serde(rename = "Strict")]
        Strict,
        #[serde(rename = "Lax")]
        Lax,
        #[serde(rename = "None")]
        None,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum CookiePriority {
        #[serde(rename = "Low")]
        Low,
        #[serde(rename = "Medium")]
        Medium,
        #[serde(rename = "High")]
        High,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum CookieSourceScheme {
        #[serde(rename = "Unset")]
        Unset,
        #[serde(rename = "NonSecure")]
        NonSecure,
        #[serde(rename = "Secure")]
        Secure,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ResourceTiming {
        #[serde(rename = "requestTime")]
        pub request_time: f64,
        #[serde(rename = "proxyStart")]
        pub proxy_start: f64,
        #[serde(rename = "proxyEnd")]
        pub proxy_end: f64,
        #[serde(rename = "dnsStart")]
        pub dns_start: f64,
        #[serde(rename = "dnsEnd")]
        pub dns_end: f64,
        #[serde(rename = "connectStart")]
        pub connect_start: f64,
        #[serde(rename = "connectEnd")]
        pub connect_end: f64,
        #[serde(rename = "sslStart")]
        pub ssl_start: f64,
        #[serde(rename = "sslEnd")]
        pub ssl_end: f64,
        #[serde(rename = "workerStart")]
        pub worker_start: f64,
        #[serde(rename = "workerReady")]
        pub worker_ready: f64,
        #[serde(rename = "workerFetchStart")]
        pub worker_fetch_start: f64,
        #[serde(rename = "workerRespondWithSettled")]
        pub worker_respond_with_settled: f64,
        #[serde(rename = "workerRouterEvaluationStart", default, skip_serializing_if = "Option::is_none")]
        pub worker_router_evaluation_start: Option<f64>,
        #[serde(rename = "workerCacheLookupStart", default, skip_serializing_if = "Option::is_none")]
        pub worker_cache_lookup_start: Option<f64>,
        #[serde(rename = "sendStart")]
        pub send_start: f64,
        #[serde(rename = "sendEnd")]
        pub send_end: f64,
        #[serde(rename = "pushStart")]
        pub push_start: f64,
        #[serde(rename = "pushEnd")]
        pub push_end: f64,
        #[serde(rename = "receiveHeadersStart")]
        pub receive_headers_start: f64,
        #[serde(rename = "receiveHeadersEnd")]
        pub receive_headers_end: f64,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum ResourcePriority {
        #[serde(rename = "VeryLow")]
        VeryLow,
        #[serde(rename = "Low")]
        Low,
        #[serde(rename = "Medium")]
        Medium,
        #[serde(rename = "High")]
        High,
        #[serde(rename = "VeryHigh")]
        VeryHigh,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum RenderBlockingBehavior {
        #[serde(rename = "Blocking")]
        Blocking,
        #[serde(rename = "InBodyParserBlocking")]
        InBodyParserBlocking,
        #[serde(rename = "NonBlocking")]
        NonBlocking,
        #[serde(rename = "NonBlockingDynamic")]
        NonBlockingDynamic,
        #[serde(rename = "PotentiallyBlocking")]
        PotentiallyBlocking,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct PostDataEntry {
        #[serde(rename = "bytes", default, skip_serializing_if = "Option::is_none")]
        pub bytes: Option<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct Request {
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "urlFragment", default, skip_serializing_if = "Option::is_none")]
        pub url_fragment: Option<String>,
        #[serde(rename = "method")]
        pub method: String,
        #[serde(rename = "headers")]
        pub headers: Headers,
        #[serde(rename = "postData", default, skip_serializing_if = "Option::is_none")]
        pub post_data: Option<String>,
        #[serde(rename = "hasPostData", default, skip_serializing_if = "Option::is_none")]
        pub has_post_data: Option<bool>,
        #[serde(rename = "postDataEntries", default, skip_serializing_if = "Option::is_none")]
        pub post_data_entries: Option<Vec<PostDataEntry>>,
        #[serde(rename = "mixedContentType", default, skip_serializing_if = "Option::is_none")]
        pub mixed_content_type: Option<super::security::MixedContentType>,
        #[serde(rename = "initialPriority")]
        pub initial_priority: ResourcePriority,
        #[serde(rename = "referrerPolicy")]
        pub referrer_policy: String,
        #[serde(rename = "isLinkPreload", default, skip_serializing_if = "Option::is_none")]
        pub is_link_preload: Option<bool>,
        #[serde(rename = "trustTokenParams", default, skip_serializing_if = "Option::is_none")]
        pub trust_token_params: Option<TrustTokenParams>,
        #[serde(rename = "isSameSite", default, skip_serializing_if = "Option::is_none")]
        pub is_same_site: Option<bool>,
        #[serde(rename = "isAdRelated", default, skip_serializing_if = "Option::is_none")]
        pub is_ad_related: Option<bool>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SignedCertificateTimestamp {
        #[serde(rename = "status")]
        pub status: String,
        #[serde(rename = "origin")]
        pub origin: String,
        #[serde(rename = "logDescription")]
        pub log_description: String,
        #[serde(rename = "logId")]
        pub log_id: String,
        #[serde(rename = "timestamp")]
        pub timestamp: f64,
        #[serde(rename = "hashAlgorithm")]
        pub hash_algorithm: String,
        #[serde(rename = "signatureAlgorithm")]
        pub signature_algorithm: String,
        #[serde(rename = "signatureData")]
        pub signature_data: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SecurityDetails {
        #[serde(rename = "protocol")]
        pub protocol: String,
        #[serde(rename = "keyExchange")]
        pub key_exchange: String,
        #[serde(rename = "keyExchangeGroup", default, skip_serializing_if = "Option::is_none")]
        pub key_exchange_group: Option<String>,
        #[serde(rename = "cipher")]
        pub cipher: String,
        #[serde(rename = "mac", default, skip_serializing_if = "Option::is_none")]
        pub mac: Option<String>,
        #[serde(rename = "certificateId")]
        pub certificate_id: super::security::CertificateId,
        #[serde(rename = "subjectName")]
        pub subject_name: String,
        #[serde(rename = "sanList")]
        pub san_list: Vec<String>,
        #[serde(rename = "issuer")]
        pub issuer: String,
        #[serde(rename = "validFrom")]
        pub valid_from: TimeSinceEpoch,
        #[serde(rename = "validTo")]
        pub valid_to: TimeSinceEpoch,
        #[serde(rename = "signedCertificateTimestampList")]
        pub signed_certificate_timestamp_list: Vec<SignedCertificateTimestamp>,
        #[serde(rename = "certificateTransparencyCompliance")]
        pub certificate_transparency_compliance: CertificateTransparencyCompliance,
        #[serde(rename = "serverSignatureAlgorithm", default, skip_serializing_if = "Option::is_none")]
        pub server_signature_algorithm: Option<i64>,
        #[serde(rename = "encryptedClientHello")]
        pub encrypted_client_hello: bool,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum CertificateTransparencyCompliance {
        #[serde(rename = "unknown")]
        Unknown,
        #[serde(rename = "not-compliant")]
        NotCompliant,
        #[serde(rename = "compliant")]
        Compliant,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum BlockedReason {
        #[serde(rename = "other")]
        Other,
        #[serde(rename = "csp")]
        Csp,
        #[serde(rename = "mixed-content")]
        MixedContent,
        #[serde(rename = "origin")]
        Origin,
        #[serde(rename = "inspector")]
        Inspector,
        #[serde(rename = "integrity")]
        Integrity,
        #[serde(rename = "subresource-filter")]
        SubresourceFilter,
        #[serde(rename = "content-type")]
        ContentType,
        #[serde(rename = "coep-frame-resource-needs-coep-header")]
        CoepFrameResourceNeedsCoepHeader,
        #[serde(rename = "coop-sandboxed-iframe-cannot-navigate-to-coop-page")]
        CoopSandboxedIframeCannotNavigateToCoopPage,
        #[serde(rename = "corp-not-same-origin")]
        CorpNotSameOrigin,
        #[serde(rename = "corp-not-same-origin-after-defaulted-to-same-origin-by-coep")]
        CorpNotSameOriginAfterDefaultedToSameOriginByCoep,
        #[serde(rename = "corp-not-same-origin-after-defaulted-to-same-origin-by-dip")]
        CorpNotSameOriginAfterDefaultedToSameOriginByDip,
        #[serde(rename = "corp-not-same-origin-after-defaulted-to-same-origin-by-coep-and-dip")]
        CorpNotSameOriginAfterDefaultedToSameOriginByCoepAndDip,
        #[serde(rename = "corp-not-same-site")]
        CorpNotSameSite,
        #[serde(rename = "sri-message-signature-mismatch")]
        SriMessageSignatureMismatch,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum CorsError {
        #[serde(rename = "DisallowedByMode")]
        DisallowedByMode,
        #[serde(rename = "InvalidResponse")]
        InvalidResponse,
        #[serde(rename = "WildcardOriginNotAllowed")]
        WildcardOriginNotAllowed,
        #[serde(rename = "MissingAllowOriginHeader")]
        MissingAllowOriginHeader,
        #[serde(rename = "MultipleAllowOriginValues")]
        MultipleAllowOriginValues,
        #[serde(rename = "InvalidAllowOriginValue")]
        InvalidAllowOriginValue,
        #[serde(rename = "AllowOriginMismatch")]
        AllowOriginMismatch,
        #[serde(rename = "InvalidAllowCredentials")]
        InvalidAllowCredentials,
        #[serde(rename = "CorsDisabledScheme")]
        CorsDisabledScheme,
        #[serde(rename = "PreflightInvalidStatus")]
        PreflightInvalidStatus,
        #[serde(rename = "PreflightDisallowedRedirect")]
        PreflightDisallowedRedirect,
        #[serde(rename = "PreflightWildcardOriginNotAllowed")]
        PreflightWildcardOriginNotAllowed,
        #[serde(rename = "PreflightMissingAllowOriginHeader")]
        PreflightMissingAllowOriginHeader,
        #[serde(rename = "PreflightMultipleAllowOriginValues")]
        PreflightMultipleAllowOriginValues,
        #[serde(rename = "PreflightInvalidAllowOriginValue")]
        PreflightInvalidAllowOriginValue,
        #[serde(rename = "PreflightAllowOriginMismatch")]
        PreflightAllowOriginMismatch,
        #[serde(rename = "PreflightInvalidAllowCredentials")]
        PreflightInvalidAllowCredentials,
        #[serde(rename = "PreflightMissingAllowExternal")]
        PreflightMissingAllowExternal,
        #[serde(rename = "PreflightInvalidAllowExternal")]
        PreflightInvalidAllowExternal,
        #[serde(rename = "InvalidAllowMethodsPreflightResponse")]
        InvalidAllowMethodsPreflightResponse,
        #[serde(rename = "InvalidAllowHeadersPreflightResponse")]
        InvalidAllowHeadersPreflightResponse,
        #[serde(rename = "MethodDisallowedByPreflightResponse")]
        MethodDisallowedByPreflightResponse,
        #[serde(rename = "HeaderDisallowedByPreflightResponse")]
        HeaderDisallowedByPreflightResponse,
        #[serde(rename = "RedirectContainsCredentials")]
        RedirectContainsCredentials,
        #[serde(rename = "InsecureLocalNetwork")]
        InsecureLocalNetwork,
        #[serde(rename = "InvalidLocalNetworkAccess")]
        InvalidLocalNetworkAccess,
        #[serde(rename = "NoCorsRedirectModeNotFollow")]
        NoCorsRedirectModeNotFollow,
        #[serde(rename = "LocalNetworkAccessPermissionDenied")]
        LocalNetworkAccessPermissionDenied,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CorsErrorStatus {
        #[serde(rename = "corsError")]
        pub cors_error: CorsError,
        #[serde(rename = "failedParameter")]
        pub failed_parameter: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum ServiceWorkerResponseSource {
        #[serde(rename = "cache-storage")]
        CacheStorage,
        #[serde(rename = "http-cache")]
        HttpCache,
        #[serde(rename = "fallback-code")]
        FallbackCode,
        #[serde(rename = "network")]
        Network,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct TrustTokenParams {
        #[serde(rename = "operation")]
        pub operation: TrustTokenOperationType,
        #[serde(rename = "refreshPolicy")]
        pub refresh_policy: String,
        #[serde(rename = "issuers", default, skip_serializing_if = "Option::is_none")]
        pub issuers: Option<Vec<String>>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum TrustTokenOperationType {
        #[serde(rename = "Issuance")]
        Issuance,
        #[serde(rename = "Redemption")]
        Redemption,
        #[serde(rename = "Signing")]
        Signing,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum AlternateProtocolUsage {
        #[serde(rename = "alternativeJobWonWithoutRace")]
        AlternativeJobWonWithoutRace,
        #[serde(rename = "alternativeJobWonRace")]
        AlternativeJobWonRace,
        #[serde(rename = "mainJobWonRace")]
        MainJobWonRace,
        #[serde(rename = "mappingMissing")]
        MappingMissing,
        #[serde(rename = "broken")]
        Broken,
        #[serde(rename = "dnsAlpnH3JobWonWithoutRace")]
        DnsAlpnH3JobWonWithoutRace,
        #[serde(rename = "dnsAlpnH3JobWonRace")]
        DnsAlpnH3JobWonRace,
        #[serde(rename = "unspecifiedReason")]
        UnspecifiedReason,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum ServiceWorkerRouterSource {
        #[serde(rename = "network")]
        Network,
        #[serde(rename = "cache")]
        Cache,
        #[serde(rename = "fetch-event")]
        FetchEvent,
        #[serde(rename = "race-network-and-fetch-handler")]
        RaceNetworkAndFetchHandler,
        #[serde(rename = "race-network-and-cache")]
        RaceNetworkAndCache,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ServiceWorkerRouterInfo {
        #[serde(rename = "ruleIdMatched", default, skip_serializing_if = "Option::is_none")]
        pub rule_id_matched: Option<i64>,
        #[serde(rename = "matchedSourceType", default, skip_serializing_if = "Option::is_none")]
        pub matched_source_type: Option<ServiceWorkerRouterSource>,
        #[serde(rename = "actualSourceType", default, skip_serializing_if = "Option::is_none")]
        pub actual_source_type: Option<ServiceWorkerRouterSource>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct Response {
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "status")]
        pub status: i64,
        #[serde(rename = "statusText")]
        pub status_text: String,
        #[serde(rename = "headers")]
        pub headers: Headers,
        #[serde(rename = "headersText", default, skip_serializing_if = "Option::is_none")]
        pub headers_text: Option<String>,
        #[serde(rename = "mimeType")]
        pub mime_type: String,
        #[serde(rename = "charset")]
        pub charset: String,
        #[serde(rename = "requestHeaders", default, skip_serializing_if = "Option::is_none")]
        pub request_headers: Option<Headers>,
        #[serde(rename = "requestHeadersText", default, skip_serializing_if = "Option::is_none")]
        pub request_headers_text: Option<String>,
        #[serde(rename = "connectionReused")]
        pub connection_reused: bool,
        #[serde(rename = "connectionId")]
        pub connection_id: f64,
        #[serde(rename = "remoteIPAddress", default, skip_serializing_if = "Option::is_none")]
        pub remote_ip_address: Option<String>,
        #[serde(rename = "remotePort", default, skip_serializing_if = "Option::is_none")]
        pub remote_port: Option<i64>,
        #[serde(rename = "fromDiskCache", default, skip_serializing_if = "Option::is_none")]
        pub from_disk_cache: Option<bool>,
        #[serde(rename = "fromServiceWorker", default, skip_serializing_if = "Option::is_none")]
        pub from_service_worker: Option<bool>,
        #[serde(rename = "fromPrefetchCache", default, skip_serializing_if = "Option::is_none")]
        pub from_prefetch_cache: Option<bool>,
        #[serde(rename = "fromEarlyHints", default, skip_serializing_if = "Option::is_none")]
        pub from_early_hints: Option<bool>,
        #[serde(rename = "serviceWorkerRouterInfo", default, skip_serializing_if = "Option::is_none")]
        pub service_worker_router_info: Option<ServiceWorkerRouterInfo>,
        #[serde(rename = "encodedDataLength")]
        pub encoded_data_length: f64,
        #[serde(rename = "timing", default, skip_serializing_if = "Option::is_none")]
        pub timing: Option<ResourceTiming>,
        #[serde(rename = "serviceWorkerResponseSource", default, skip_serializing_if = "Option::is_none")]
        pub service_worker_response_source: Option<ServiceWorkerResponseSource>,
        #[serde(rename = "responseTime", default, skip_serializing_if = "Option::is_none")]
        pub response_time: Option<TimeSinceEpoch>,
        #[serde(rename = "cacheStorageCacheName", default, skip_serializing_if = "Option::is_none")]
        pub cache_storage_cache_name: Option<String>,
        #[serde(rename = "protocol", default, skip_serializing_if = "Option::is_none")]
        pub protocol: Option<String>,
        #[serde(rename = "alternateProtocolUsage", default, skip_serializing_if = "Option::is_none")]
        pub alternate_protocol_usage: Option<AlternateProtocolUsage>,
        #[serde(rename = "securityState")]
        pub security_state: super::security::SecurityState,
        #[serde(rename = "securityDetails", default, skip_serializing_if = "Option::is_none")]
        pub security_details: Option<SecurityDetails>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct WebSocketRequest {
        #[serde(rename = "headers")]
        pub headers: Headers,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct WebSocketResponse {
        #[serde(rename = "status")]
        pub status: i64,
        #[serde(rename = "statusText")]
        pub status_text: String,
        #[serde(rename = "headers")]
        pub headers: Headers,
        #[serde(rename = "headersText", default, skip_serializing_if = "Option::is_none")]
        pub headers_text: Option<String>,
        #[serde(rename = "requestHeaders", default, skip_serializing_if = "Option::is_none")]
        pub request_headers: Option<Headers>,
        #[serde(rename = "requestHeadersText", default, skip_serializing_if = "Option::is_none")]
        pub request_headers_text: Option<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct WebSocketFrame {
        #[serde(rename = "opcode")]
        pub opcode: f64,
        #[serde(rename = "mask")]
        pub mask: bool,
        #[serde(rename = "payloadData")]
        pub payload_data: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CachedResource {
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "type")]
        pub r#type: ResourceType,
        #[serde(rename = "response", default, skip_serializing_if = "Option::is_none")]
        pub response: Option<Response>,
        #[serde(rename = "bodySize")]
        pub body_size: f64,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct Initiator {
        #[serde(rename = "type")]
        pub r#type: String,
        #[serde(rename = "stack", default, skip_serializing_if = "Option::is_none")]
        pub stack: Option<super::runtime::StackTrace>,
        #[serde(rename = "url", default, skip_serializing_if = "Option::is_none")]
        pub url: Option<String>,
        #[serde(rename = "lineNumber", default, skip_serializing_if = "Option::is_none")]
        pub line_number: Option<f64>,
        #[serde(rename = "columnNumber", default, skip_serializing_if = "Option::is_none")]
        pub column_number: Option<f64>,
        #[serde(rename = "requestId", default, skip_serializing_if = "Option::is_none")]
        pub request_id: Option<RequestId>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CookiePartitionKey {
        #[serde(rename = "topLevelSite")]
        pub top_level_site: String,
        #[serde(rename = "hasCrossSiteAncestor")]
        pub has_cross_site_ancestor: bool,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct Cookie {
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "value")]
        pub value: String,
        #[serde(rename = "domain")]
        pub domain: String,
        #[serde(rename = "path")]
        pub path: String,
        #[serde(rename = "expires")]
        pub expires: f64,
        #[serde(rename = "size")]
        pub size: i64,
        #[serde(rename = "httpOnly")]
        pub http_only: bool,
        #[serde(rename = "secure")]
        pub secure: bool,
        #[serde(rename = "session")]
        pub session: bool,
        #[serde(rename = "sameSite", default, skip_serializing_if = "Option::is_none")]
        pub same_site: Option<CookieSameSite>,
        #[serde(rename = "priority")]
        pub priority: CookiePriority,
        #[serde(rename = "sourceScheme")]
        pub source_scheme: CookieSourceScheme,
        #[serde(rename = "sourcePort")]
        pub source_port: i64,
        #[serde(rename = "partitionKey", default, skip_serializing_if = "Option::is_none")]
        pub partition_key: Option<CookiePartitionKey>,
        #[serde(rename = "partitionKeyOpaque", default, skip_serializing_if = "Option::is_none")]
        pub partition_key_opaque: Option<bool>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum SetCookieBlockedReason {
        #[serde(rename = "SecureOnly")]
        SecureOnly,
        #[serde(rename = "SameSiteStrict")]
        SameSiteStrict,
        #[serde(rename = "SameSiteLax")]
        SameSiteLax,
        #[serde(rename = "SameSiteUnspecifiedTreatedAsLax")]
        SameSiteUnspecifiedTreatedAsLax,
        #[serde(rename = "SameSiteNoneInsecure")]
        SameSiteNoneInsecure,
        #[serde(rename = "UserPreferences")]
        UserPreferences,
        #[serde(rename = "ThirdPartyPhaseout")]
        ThirdPartyPhaseout,
        #[serde(rename = "SyntaxError")]
        SyntaxError,
        #[serde(rename = "SchemeNotSupported")]
        SchemeNotSupported,
        #[serde(rename = "OverwriteSecure")]
        OverwriteSecure,
        #[serde(rename = "InvalidDomain")]
        InvalidDomain,
        #[serde(rename = "InvalidPrefix")]
        InvalidPrefix,
        #[serde(rename = "UnknownError")]
        UnknownError,
        #[serde(rename = "SchemefulSameSiteStrict")]
        SchemefulSameSiteStrict,
        #[serde(rename = "SchemefulSameSiteLax")]
        SchemefulSameSiteLax,
        #[serde(rename = "SchemefulSameSiteUnspecifiedTreatedAsLax")]
        SchemefulSameSiteUnspecifiedTreatedAsLax,
        #[serde(rename = "NameValuePairExceedsMaxSize")]
        NameValuePairExceedsMaxSize,
        #[serde(rename = "DisallowedCharacter")]
        DisallowedCharacter,
        #[serde(rename = "NoCookieContent")]
        NoCookieContent,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum CookieBlockedReason {
        #[serde(rename = "SecureOnly")]
        SecureOnly,
        #[serde(rename = "NotOnPath")]
        NotOnPath,
        #[serde(rename = "DomainMismatch")]
        DomainMismatch,
        #[serde(rename = "SameSiteStrict")]
        SameSiteStrict,
        #[serde(rename = "SameSiteLax")]
        SameSiteLax,
        #[serde(rename = "SameSiteUnspecifiedTreatedAsLax")]
        SameSiteUnspecifiedTreatedAsLax,
        #[serde(rename = "SameSiteNoneInsecure")]
        SameSiteNoneInsecure,
        #[serde(rename = "UserPreferences")]
        UserPreferences,
        #[serde(rename = "ThirdPartyPhaseout")]
        ThirdPartyPhaseout,
        #[serde(rename = "UnknownError")]
        UnknownError,
        #[serde(rename = "SchemefulSameSiteStrict")]
        SchemefulSameSiteStrict,
        #[serde(rename = "SchemefulSameSiteLax")]
        SchemefulSameSiteLax,
        #[serde(rename = "SchemefulSameSiteUnspecifiedTreatedAsLax")]
        SchemefulSameSiteUnspecifiedTreatedAsLax,
        #[serde(rename = "NameValuePairExceedsMaxSize")]
        NameValuePairExceedsMaxSize,
        #[serde(rename = "PortMismatch")]
        PortMismatch,
        #[serde(rename = "SchemeMismatch")]
        SchemeMismatch,
        #[serde(rename = "AnonymousContext")]
        AnonymousContext,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum CookieExemptionReason {
        #[serde(rename = "None")]
        None,
        #[serde(rename = "UserSetting")]
        UserSetting,
        #[serde(rename = "EnterprisePolicy")]
        EnterprisePolicy,
        #[serde(rename = "StorageAccess")]
        StorageAccess,
        #[serde(rename = "TopLevelStorageAccess")]
        TopLevelStorageAccess,
        #[serde(rename = "Scheme")]
        Scheme,
        #[serde(rename = "SameSiteNoneCookiesInSandbox")]
        SameSiteNoneCookiesInSandbox,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct BlockedSetCookieWithReason {
        #[serde(rename = "blockedReasons")]
        pub blocked_reasons: Vec<SetCookieBlockedReason>,
        #[serde(rename = "cookieLine")]
        pub cookie_line: String,
        #[serde(rename = "cookie", default, skip_serializing_if = "Option::is_none")]
        pub cookie: Option<Cookie>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ExemptedSetCookieWithReason {
        #[serde(rename = "exemptionReason")]
        pub exemption_reason: CookieExemptionReason,
        #[serde(rename = "cookieLine")]
        pub cookie_line: String,
        #[serde(rename = "cookie")]
        pub cookie: Cookie,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AssociatedCookie {
        #[serde(rename = "cookie")]
        pub cookie: Cookie,
        #[serde(rename = "blockedReasons")]
        pub blocked_reasons: Vec<CookieBlockedReason>,
        #[serde(rename = "exemptionReason", default, skip_serializing_if = "Option::is_none")]
        pub exemption_reason: Option<CookieExemptionReason>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CookieParam {
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "value")]
        pub value: String,
        #[serde(rename = "url", default, skip_serializing_if = "Option::is_none")]
        pub url: Option<String>,
        #[serde(rename = "domain", default, skip_serializing_if = "Option::is_none")]
        pub domain: Option<String>,
        #[serde(rename = "path", default, skip_serializing_if = "Option::is_none")]
        pub path: Option<String>,
        #[serde(rename = "secure", default, skip_serializing_if = "Option::is_none")]
        pub secure: Option<bool>,
        #[serde(rename = "httpOnly", default, skip_serializing_if = "Option::is_none")]
        pub http_only: Option<bool>,
        #[serde(rename = "sameSite", default, skip_serializing_if = "Option::is_none")]
        pub same_site: Option<CookieSameSite>,
        #[serde(rename = "expires", default, skip_serializing_if = "Option::is_none")]
        pub expires: Option<TimeSinceEpoch>,
        #[serde(rename = "priority", default, skip_serializing_if = "Option::is_none")]
        pub priority: Option<CookiePriority>,
        #[serde(rename = "sourceScheme", default, skip_serializing_if = "Option::is_none")]
        pub source_scheme: Option<CookieSourceScheme>,
        #[serde(rename = "sourcePort", default, skip_serializing_if = "Option::is_none")]
        pub source_port: Option<i64>,
        #[serde(rename = "partitionKey", default, skip_serializing_if = "Option::is_none")]
        pub partition_key: Option<CookiePartitionKey>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AuthChallenge {
        #[serde(rename = "source", default, skip_serializing_if = "Option::is_none")]
        pub source: Option<String>,
        #[serde(rename = "origin")]
        pub origin: String,
        #[serde(rename = "scheme")]
        pub scheme: String,
        #[serde(rename = "realm")]
        pub realm: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AuthChallengeResponse {
        #[serde(rename = "response")]
        pub response: String,
        #[serde(rename = "username", default, skip_serializing_if = "Option::is_none")]
        pub username: Option<String>,
        #[serde(rename = "password", default, skip_serializing_if = "Option::is_none")]
        pub password: Option<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SignedExchangeSignature {
        #[serde(rename = "label")]
        pub label: String,
        #[serde(rename = "signature")]
        pub signature: String,
        #[serde(rename = "integrity")]
        pub integrity: String,
        #[serde(rename = "certUrl", default, skip_serializing_if = "Option::is_none")]
        pub cert_url: Option<String>,
        #[serde(rename = "certSha256", default, skip_serializing_if = "Option::is_none")]
        pub cert_sha256: Option<String>,
        #[serde(rename = "validityUrl")]
        pub validity_url: String,
        #[serde(rename = "date")]
        pub date: i64,
        #[serde(rename = "expires")]
        pub expires: i64,
        #[serde(rename = "certificates", default, skip_serializing_if = "Option::is_none")]
        pub certificates: Option<Vec<String>>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SignedExchangeHeader {
        #[serde(rename = "requestUrl")]
        pub request_url: String,
        #[serde(rename = "responseCode")]
        pub response_code: i64,
        #[serde(rename = "responseHeaders")]
        pub response_headers: Headers,
        #[serde(rename = "signatures")]
        pub signatures: Vec<SignedExchangeSignature>,
        #[serde(rename = "headerIntegrity")]
        pub header_integrity: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum SignedExchangeErrorField {
        #[serde(rename = "signatureSig")]
        SignatureSig,
        #[serde(rename = "signatureIntegrity")]
        SignatureIntegrity,
        #[serde(rename = "signatureCertUrl")]
        SignatureCertUrl,
        #[serde(rename = "signatureCertSha256")]
        SignatureCertSha256,
        #[serde(rename = "signatureValidityUrl")]
        SignatureValidityUrl,
        #[serde(rename = "signatureTimestamps")]
        SignatureTimestamps,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SignedExchangeError {
        #[serde(rename = "message")]
        pub message: String,
        #[serde(rename = "signatureIndex", default, skip_serializing_if = "Option::is_none")]
        pub signature_index: Option<i64>,
        #[serde(rename = "errorField", default, skip_serializing_if = "Option::is_none")]
        pub error_field: Option<SignedExchangeErrorField>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SignedExchangeInfo {
        #[serde(rename = "outerResponse")]
        pub outer_response: Response,
        #[serde(rename = "hasExtraInfo")]
        pub has_extra_info: bool,
        #[serde(rename = "header", default, skip_serializing_if = "Option::is_none")]
        pub header: Option<SignedExchangeHeader>,
        #[serde(rename = "securityDetails", default, skip_serializing_if = "Option::is_none")]
        pub security_details: Option<SecurityDetails>,
        #[serde(rename = "errors", default, skip_serializing_if = "Option::is_none")]
        pub errors: Option<Vec<SignedExchangeError>>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct NetworkConditions {
        #[serde(rename = "urlPattern")]
        pub url_pattern: String,
        #[serde(rename = "latency")]
        pub latency: f64,
        #[serde(rename = "downloadThroughput")]
        pub download_throughput: f64,
        #[serde(rename = "uploadThroughput")]
        pub upload_throughput: f64,
        #[serde(rename = "connectionType", default, skip_serializing_if = "Option::is_none")]
        pub connection_type: Option<ConnectionType>,
        #[serde(rename = "packetLoss", default, skip_serializing_if = "Option::is_none")]
        pub packet_loss: Option<f64>,
        #[serde(rename = "packetQueueLength", default, skip_serializing_if = "Option::is_none")]
        pub packet_queue_length: Option<i64>,
        #[serde(rename = "packetReordering", default, skip_serializing_if = "Option::is_none")]
        pub packet_reordering: Option<bool>,
        #[serde(rename = "offline", default, skip_serializing_if = "Option::is_none")]
        pub offline: Option<bool>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct BlockPattern {
        #[serde(rename = "urlPattern")]
        pub url_pattern: String,
        #[serde(rename = "block")]
        pub block: bool,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum DirectSocketDnsQueryType {
        #[serde(rename = "ipv4")]
        Ipv4,
        #[serde(rename = "ipv6")]
        Ipv6,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DirectTCPSocketOptions {
        #[serde(rename = "noDelay")]
        pub no_delay: bool,
        #[serde(rename = "keepAliveDelay", default, skip_serializing_if = "Option::is_none")]
        pub keep_alive_delay: Option<f64>,
        #[serde(rename = "sendBufferSize", default, skip_serializing_if = "Option::is_none")]
        pub send_buffer_size: Option<f64>,
        #[serde(rename = "receiveBufferSize", default, skip_serializing_if = "Option::is_none")]
        pub receive_buffer_size: Option<f64>,
        #[serde(rename = "dnsQueryType", default, skip_serializing_if = "Option::is_none")]
        pub dns_query_type: Option<DirectSocketDnsQueryType>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DirectUDPSocketOptions {
        #[serde(rename = "remoteAddr", default, skip_serializing_if = "Option::is_none")]
        pub remote_addr: Option<String>,
        #[serde(rename = "remotePort", default, skip_serializing_if = "Option::is_none")]
        pub remote_port: Option<i64>,
        #[serde(rename = "localAddr", default, skip_serializing_if = "Option::is_none")]
        pub local_addr: Option<String>,
        #[serde(rename = "localPort", default, skip_serializing_if = "Option::is_none")]
        pub local_port: Option<i64>,
        #[serde(rename = "dnsQueryType", default, skip_serializing_if = "Option::is_none")]
        pub dns_query_type: Option<DirectSocketDnsQueryType>,
        #[serde(rename = "sendBufferSize", default, skip_serializing_if = "Option::is_none")]
        pub send_buffer_size: Option<f64>,
        #[serde(rename = "receiveBufferSize", default, skip_serializing_if = "Option::is_none")]
        pub receive_buffer_size: Option<f64>,
        #[serde(rename = "multicastLoopback", default, skip_serializing_if = "Option::is_none")]
        pub multicast_loopback: Option<bool>,
        #[serde(rename = "multicastTimeToLive", default, skip_serializing_if = "Option::is_none")]
        pub multicast_time_to_live: Option<i64>,
        #[serde(rename = "multicastAllowAddressSharing", default, skip_serializing_if = "Option::is_none")]
        pub multicast_allow_address_sharing: Option<bool>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DirectUDPMessage {
        #[serde(rename = "data")]
        pub data: String,
        #[serde(rename = "remoteAddr", default, skip_serializing_if = "Option::is_none")]
        pub remote_addr: Option<String>,
        #[serde(rename = "remotePort", default, skip_serializing_if = "Option::is_none")]
        pub remote_port: Option<i64>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum LocalNetworkAccessRequestPolicy {
        #[serde(rename = "Allow")]
        Allow,
        #[serde(rename = "BlockFromInsecureToMorePrivate")]
        BlockFromInsecureToMorePrivate,
        #[serde(rename = "WarnFromInsecureToMorePrivate")]
        WarnFromInsecureToMorePrivate,
        #[serde(rename = "PermissionBlock")]
        PermissionBlock,
        #[serde(rename = "PermissionWarn")]
        PermissionWarn,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum IPAddressSpace {
        #[serde(rename = "Loopback")]
        Loopback,
        #[serde(rename = "Local")]
        Local,
        #[serde(rename = "Public")]
        Public,
        #[serde(rename = "Unknown")]
        Unknown,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ConnectTiming {
        #[serde(rename = "requestTime")]
        pub request_time: f64,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClientSecurityState {
        #[serde(rename = "initiatorIsSecureContext")]
        pub initiator_is_secure_context: bool,
        #[serde(rename = "initiatorIPAddressSpace")]
        pub initiator_ip_address_space: IPAddressSpace,
        #[serde(rename = "localNetworkAccessRequestPolicy")]
        pub local_network_access_request_policy: LocalNetworkAccessRequestPolicy,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AdScriptIdentifier {
        #[serde(rename = "scriptId")]
        pub script_id: super::runtime::ScriptId,
        #[serde(rename = "debuggerId")]
        pub debugger_id: super::runtime::UniqueDebuggerId,
        #[serde(rename = "name")]
        pub name: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AdAncestry {
        #[serde(rename = "ancestryChain")]
        pub ancestry_chain: Vec<AdScriptIdentifier>,
        #[serde(rename = "rootScriptFilterlistRule", default, skip_serializing_if = "Option::is_none")]
        pub root_script_filterlist_rule: Option<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AdProvenance {
        #[serde(rename = "filterlistRule", default, skip_serializing_if = "Option::is_none")]
        pub filterlist_rule: Option<String>,
        #[serde(rename = "adScriptAncestry", default, skip_serializing_if = "Option::is_none")]
        pub ad_script_ancestry: Option<AdAncestry>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum CrossOriginOpenerPolicyValue {
        #[serde(rename = "SameOrigin")]
        SameOrigin,
        #[serde(rename = "SameOriginAllowPopups")]
        SameOriginAllowPopups,
        #[serde(rename = "RestrictProperties")]
        RestrictProperties,
        #[serde(rename = "UnsafeNone")]
        UnsafeNone,
        #[serde(rename = "SameOriginPlusCoep")]
        SameOriginPlusCoep,
        #[serde(rename = "RestrictPropertiesPlusCoep")]
        RestrictPropertiesPlusCoep,
        #[serde(rename = "NoopenerAllowPopups")]
        NoopenerAllowPopups,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CrossOriginOpenerPolicyStatus {
        #[serde(rename = "value")]
        pub value: CrossOriginOpenerPolicyValue,
        #[serde(rename = "reportOnlyValue")]
        pub report_only_value: CrossOriginOpenerPolicyValue,
        #[serde(rename = "reportingEndpoint", default, skip_serializing_if = "Option::is_none")]
        pub reporting_endpoint: Option<String>,
        #[serde(rename = "reportOnlyReportingEndpoint", default, skip_serializing_if = "Option::is_none")]
        pub report_only_reporting_endpoint: Option<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum CrossOriginEmbedderPolicyValue {
        #[serde(rename = "None")]
        None,
        #[serde(rename = "Credentialless")]
        Credentialless,
        #[serde(rename = "RequireCorp")]
        RequireCorp,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CrossOriginEmbedderPolicyStatus {
        #[serde(rename = "value")]
        pub value: CrossOriginEmbedderPolicyValue,
        #[serde(rename = "reportOnlyValue")]
        pub report_only_value: CrossOriginEmbedderPolicyValue,
        #[serde(rename = "reportingEndpoint", default, skip_serializing_if = "Option::is_none")]
        pub reporting_endpoint: Option<String>,
        #[serde(rename = "reportOnlyReportingEndpoint", default, skip_serializing_if = "Option::is_none")]
        pub report_only_reporting_endpoint: Option<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum ContentSecurityPolicySource {
        #[serde(rename = "HTTP")]
        HTTP,
        #[serde(rename = "Meta")]
        Meta,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ContentSecurityPolicyStatus {
        #[serde(rename = "effectiveDirectives")]
        pub effective_directives: String,
        #[serde(rename = "isEnforced")]
        pub is_enforced: bool,
        #[serde(rename = "source")]
        pub source: ContentSecurityPolicySource,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SecurityIsolationStatus {
        #[serde(rename = "coop", default, skip_serializing_if = "Option::is_none")]
        pub coop: Option<CrossOriginOpenerPolicyStatus>,
        #[serde(rename = "coep", default, skip_serializing_if = "Option::is_none")]
        pub coep: Option<CrossOriginEmbedderPolicyStatus>,
        #[serde(rename = "csp", default, skip_serializing_if = "Option::is_none")]
        pub csp: Option<Vec<ContentSecurityPolicyStatus>>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum ReportStatus {
        #[serde(rename = "Queued")]
        Queued,
        #[serde(rename = "Pending")]
        Pending,
        #[serde(rename = "MarkedForRemoval")]
        MarkedForRemoval,
        #[serde(rename = "Success")]
        Success,
    }
    pub type ReportId = String;
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ReportingApiReport {
        #[serde(rename = "id")]
        pub id: ReportId,
        #[serde(rename = "initiatorUrl")]
        pub initiator_url: String,
        #[serde(rename = "destination")]
        pub destination: String,
        #[serde(rename = "type")]
        pub r#type: String,
        #[serde(rename = "timestamp")]
        pub timestamp: super::network::TimeSinceEpoch,
        #[serde(rename = "depth")]
        pub depth: i64,
        #[serde(rename = "completedAttempts")]
        pub completed_attempts: i64,
        #[serde(rename = "body")]
        pub body: serde_json::Value,
        #[serde(rename = "status")]
        pub status: ReportStatus,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ReportingApiEndpoint {
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "groupName")]
        pub group_name: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DeviceBoundSessionKey {
        #[serde(rename = "site")]
        pub site: String,
        #[serde(rename = "id")]
        pub id: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DeviceBoundSessionWithUsage {
        #[serde(rename = "sessionKey")]
        pub session_key: DeviceBoundSessionKey,
        #[serde(rename = "usage")]
        pub usage: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DeviceBoundSessionCookieCraving {
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "domain")]
        pub domain: String,
        #[serde(rename = "path")]
        pub path: String,
        #[serde(rename = "secure")]
        pub secure: bool,
        #[serde(rename = "httpOnly")]
        pub http_only: bool,
        #[serde(rename = "sameSite", default, skip_serializing_if = "Option::is_none")]
        pub same_site: Option<CookieSameSite>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DeviceBoundSessionUrlRule {
        #[serde(rename = "ruleType")]
        pub rule_type: String,
        #[serde(rename = "hostPattern")]
        pub host_pattern: String,
        #[serde(rename = "pathPrefix")]
        pub path_prefix: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DeviceBoundSessionInclusionRules {
        #[serde(rename = "origin")]
        pub origin: String,
        #[serde(rename = "includeSite")]
        pub include_site: bool,
        #[serde(rename = "urlRules")]
        pub url_rules: Vec<DeviceBoundSessionUrlRule>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DeviceBoundSession {
        #[serde(rename = "key")]
        pub key: DeviceBoundSessionKey,
        #[serde(rename = "refreshUrl")]
        pub refresh_url: String,
        #[serde(rename = "inclusionRules")]
        pub inclusion_rules: DeviceBoundSessionInclusionRules,
        #[serde(rename = "cookieCravings")]
        pub cookie_cravings: Vec<DeviceBoundSessionCookieCraving>,
        #[serde(rename = "expiryDate")]
        pub expiry_date: super::network::TimeSinceEpoch,
        #[serde(rename = "cachedChallenge", default, skip_serializing_if = "Option::is_none")]
        pub cached_challenge: Option<String>,
        #[serde(rename = "allowedRefreshInitiators")]
        pub allowed_refresh_initiators: Vec<String>,
    }
    pub type DeviceBoundSessionEventId = String;
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum DeviceBoundSessionFetchResult {
        #[serde(rename = "Success")]
        Success,
        #[serde(rename = "SigningKeyGenerationError")]
        SigningKeyGenerationError,
        #[serde(rename = "AttestationKeyGenerationError")]
        AttestationKeyGenerationError,
        #[serde(rename = "SigningError")]
        SigningError,
        #[serde(rename = "TransientSigningError")]
        TransientSigningError,
        #[serde(rename = "ServerRequestedTermination")]
        ServerRequestedTermination,
        #[serde(rename = "InvalidSessionId")]
        InvalidSessionId,
        #[serde(rename = "InvalidChallenge")]
        InvalidChallenge,
        #[serde(rename = "TooManyChallenges")]
        TooManyChallenges,
        #[serde(rename = "InvalidFetcherUrl")]
        InvalidFetcherUrl,
        #[serde(rename = "InvalidRefreshUrl")]
        InvalidRefreshUrl,
        #[serde(rename = "TransientHttpError")]
        TransientHttpError,
        #[serde(rename = "ScopeOriginSameSiteMismatch")]
        ScopeOriginSameSiteMismatch,
        #[serde(rename = "RefreshUrlSameSiteMismatch")]
        RefreshUrlSameSiteMismatch,
        #[serde(rename = "MismatchedSessionId")]
        MismatchedSessionId,
        #[serde(rename = "MissingScope")]
        MissingScope,
        #[serde(rename = "NoCredentials")]
        NoCredentials,
        #[serde(rename = "SubdomainRegistrationWellKnownUnavailable")]
        SubdomainRegistrationWellKnownUnavailable,
        #[serde(rename = "SubdomainRegistrationUnauthorized")]
        SubdomainRegistrationUnauthorized,
        #[serde(rename = "SubdomainRegistrationWellKnownMalformed")]
        SubdomainRegistrationWellKnownMalformed,
        #[serde(rename = "SessionProviderWellKnownUnavailable")]
        SessionProviderWellKnownUnavailable,
        #[serde(rename = "RelyingPartyWellKnownUnavailable")]
        RelyingPartyWellKnownUnavailable,
        #[serde(rename = "FederatedKeyThumbprintMismatch")]
        FederatedKeyThumbprintMismatch,
        #[serde(rename = "InvalidFederatedSessionUrl")]
        InvalidFederatedSessionUrl,
        #[serde(rename = "InvalidFederatedKey")]
        InvalidFederatedKey,
        #[serde(rename = "TooManyRelyingOriginLabels")]
        TooManyRelyingOriginLabels,
        #[serde(rename = "BoundCookieSetForbidden")]
        BoundCookieSetForbidden,
        #[serde(rename = "NetError")]
        NetError,
        #[serde(rename = "ProxyError")]
        ProxyError,
        #[serde(rename = "EmptySessionConfig")]
        EmptySessionConfig,
        #[serde(rename = "InvalidCredentialsConfig")]
        InvalidCredentialsConfig,
        #[serde(rename = "InvalidCredentialsType")]
        InvalidCredentialsType,
        #[serde(rename = "InvalidCredentialsEmptyName")]
        InvalidCredentialsEmptyName,
        #[serde(rename = "InvalidCredentialsCookie")]
        InvalidCredentialsCookie,
        #[serde(rename = "PersistentHttpError")]
        PersistentHttpError,
        #[serde(rename = "RegistrationAttemptedChallenge")]
        RegistrationAttemptedChallenge,
        #[serde(rename = "InvalidScopeOrigin")]
        InvalidScopeOrigin,
        #[serde(rename = "ScopeOriginContainsPath")]
        ScopeOriginContainsPath,
        #[serde(rename = "RefreshInitiatorNotString")]
        RefreshInitiatorNotString,
        #[serde(rename = "RefreshInitiatorInvalidHostPattern")]
        RefreshInitiatorInvalidHostPattern,
        #[serde(rename = "InvalidScopeSpecification")]
        InvalidScopeSpecification,
        #[serde(rename = "MissingScopeSpecificationType")]
        MissingScopeSpecificationType,
        #[serde(rename = "EmptyScopeSpecificationDomain")]
        EmptyScopeSpecificationDomain,
        #[serde(rename = "EmptyScopeSpecificationPath")]
        EmptyScopeSpecificationPath,
        #[serde(rename = "InvalidScopeSpecificationType")]
        InvalidScopeSpecificationType,
        #[serde(rename = "InvalidScopeIncludeSite")]
        InvalidScopeIncludeSite,
        #[serde(rename = "MissingScopeIncludeSite")]
        MissingScopeIncludeSite,
        #[serde(rename = "FederatedNotAuthorizedByProvider")]
        FederatedNotAuthorizedByProvider,
        #[serde(rename = "FederatedNotAuthorizedByRelyingParty")]
        FederatedNotAuthorizedByRelyingParty,
        #[serde(rename = "SessionProviderWellKnownMalformed")]
        SessionProviderWellKnownMalformed,
        #[serde(rename = "SessionProviderWellKnownHasProviderOrigin")]
        SessionProviderWellKnownHasProviderOrigin,
        #[serde(rename = "RelyingPartyWellKnownMalformed")]
        RelyingPartyWellKnownMalformed,
        #[serde(rename = "RelyingPartyWellKnownHasRelyingOrigins")]
        RelyingPartyWellKnownHasRelyingOrigins,
        #[serde(rename = "InvalidFederatedSessionProviderSessionMissing")]
        InvalidFederatedSessionProviderSessionMissing,
        #[serde(rename = "InvalidFederatedSessionWrongProviderOrigin")]
        InvalidFederatedSessionWrongProviderOrigin,
        #[serde(rename = "InvalidCredentialsCookieCreationTime")]
        InvalidCredentialsCookieCreationTime,
        #[serde(rename = "InvalidCredentialsCookieName")]
        InvalidCredentialsCookieName,
        #[serde(rename = "InvalidCredentialsCookieParsing")]
        InvalidCredentialsCookieParsing,
        #[serde(rename = "InvalidCredentialsCookieUnpermittedAttribute")]
        InvalidCredentialsCookieUnpermittedAttribute,
        #[serde(rename = "InvalidCredentialsCookieInvalidDomain")]
        InvalidCredentialsCookieInvalidDomain,
        #[serde(rename = "InvalidCredentialsCookiePrefix")]
        InvalidCredentialsCookiePrefix,
        #[serde(rename = "InvalidScopeRulePath")]
        InvalidScopeRulePath,
        #[serde(rename = "InvalidScopeRuleHostPattern")]
        InvalidScopeRuleHostPattern,
        #[serde(rename = "ScopeRuleOriginScopedHostPatternMismatch")]
        ScopeRuleOriginScopedHostPatternMismatch,
        #[serde(rename = "ScopeRuleSiteScopedHostPatternMismatch")]
        ScopeRuleSiteScopedHostPatternMismatch,
        #[serde(rename = "SigningQuotaExceeded")]
        SigningQuotaExceeded,
        #[serde(rename = "InvalidConfigJson")]
        InvalidConfigJson,
        #[serde(rename = "InvalidFederatedSessionProviderFailedToRestoreKey")]
        InvalidFederatedSessionProviderFailedToRestoreKey,
        #[serde(rename = "FailedToUnwrapKey")]
        FailedToUnwrapKey,
        #[serde(rename = "SessionDeletedDuringRefresh")]
        SessionDeletedDuringRefresh,
        #[serde(rename = "CrossOriginRegistrationSiteNotIncluded")]
        CrossOriginRegistrationSiteNotIncluded,
        #[serde(rename = "InvalidPreProvisionedKeyInitiatorMissing")]
        InvalidPreProvisionedKeyInitiatorMissing,
        #[serde(rename = "PreProvisionedKeyAccessNotGranted")]
        PreProvisionedKeyAccessNotGranted,
        #[serde(rename = "PreProvisionedKeyNotFound")]
        PreProvisionedKeyNotFound,
        #[serde(rename = "AttestationCertificationError")]
        AttestationCertificationError,
        #[serde(rename = "AttestationSigningError")]
        AttestationSigningError,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DeviceBoundSessionFailedRequest {
        #[serde(rename = "requestUrl")]
        pub request_url: String,
        #[serde(rename = "netError", default, skip_serializing_if = "Option::is_none")]
        pub net_error: Option<String>,
        #[serde(rename = "responseError", default, skip_serializing_if = "Option::is_none")]
        pub response_error: Option<i64>,
        #[serde(rename = "responseErrorBody", default, skip_serializing_if = "Option::is_none")]
        pub response_error_body: Option<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CreationEventDetails {
        #[serde(rename = "fetchResult")]
        pub fetch_result: DeviceBoundSessionFetchResult,
        #[serde(rename = "newSession", default, skip_serializing_if = "Option::is_none")]
        pub new_session: Option<DeviceBoundSession>,
        #[serde(rename = "failedRequest", default, skip_serializing_if = "Option::is_none")]
        pub failed_request: Option<DeviceBoundSessionFailedRequest>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RefreshEventDetails {
        #[serde(rename = "refreshResult")]
        pub refresh_result: String,
        #[serde(rename = "fetchResult", default, skip_serializing_if = "Option::is_none")]
        pub fetch_result: Option<DeviceBoundSessionFetchResult>,
        #[serde(rename = "newSession", default, skip_serializing_if = "Option::is_none")]
        pub new_session: Option<DeviceBoundSession>,
        #[serde(rename = "wasFullyProactiveRefresh")]
        pub was_fully_proactive_refresh: bool,
        #[serde(rename = "failedRequest", default, skip_serializing_if = "Option::is_none")]
        pub failed_request: Option<DeviceBoundSessionFailedRequest>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct TerminationEventDetails {
        #[serde(rename = "deletionReason")]
        pub deletion_reason: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ChallengeEventDetails {
        #[serde(rename = "challengeResult")]
        pub challenge_result: String,
        #[serde(rename = "challenge")]
        pub challenge: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct LoadNetworkResourcePageResult {
        #[serde(rename = "success")]
        pub success: bool,
        #[serde(rename = "netError", default, skip_serializing_if = "Option::is_none")]
        pub net_error: Option<f64>,
        #[serde(rename = "netErrorName", default, skip_serializing_if = "Option::is_none")]
        pub net_error_name: Option<String>,
        #[serde(rename = "httpStatusCode", default, skip_serializing_if = "Option::is_none")]
        pub http_status_code: Option<f64>,
        #[serde(rename = "stream", default, skip_serializing_if = "Option::is_none")]
        pub stream: Option<super::io::StreamHandle>,
        #[serde(rename = "headers", default, skip_serializing_if = "Option::is_none")]
        pub headers: Option<super::network::Headers>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct LoadNetworkResourceOptions {
        #[serde(rename = "disableCache")]
        pub disable_cache: bool,
        #[serde(rename = "includeCredentials")]
        pub include_credentials: bool,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CanClearBrowserCacheParams {
    }
    impl CanClearBrowserCacheParams {
        pub const METHOD: &'static str = "Network.canClearBrowserCache";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CanClearBrowserCacheReturns {
        #[serde(rename = "result")]
        pub result: bool,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CanClearBrowserCookiesParams {
    }
    impl CanClearBrowserCookiesParams {
        pub const METHOD: &'static str = "Network.canClearBrowserCookies";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CanClearBrowserCookiesReturns {
        #[serde(rename = "result")]
        pub result: bool,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CanEmulateNetworkConditionsParams {
    }
    impl CanEmulateNetworkConditionsParams {
        pub const METHOD: &'static str = "Network.canEmulateNetworkConditions";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CanEmulateNetworkConditionsReturns {
        #[serde(rename = "result")]
        pub result: bool,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearBrowserCacheParams {
    }
    impl ClearBrowserCacheParams {
        pub const METHOD: &'static str = "Network.clearBrowserCache";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearBrowserCacheReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearBrowserCookiesParams {
    }
    impl ClearBrowserCookiesParams {
        pub const METHOD: &'static str = "Network.clearBrowserCookies";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearBrowserCookiesReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DeleteCookiesParams {
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "url", default, skip_serializing_if = "Option::is_none")]
        pub url: Option<String>,
        #[serde(rename = "domain", default, skip_serializing_if = "Option::is_none")]
        pub domain: Option<String>,
        #[serde(rename = "path", default, skip_serializing_if = "Option::is_none")]
        pub path: Option<String>,
        #[serde(rename = "partitionKey", default, skip_serializing_if = "Option::is_none")]
        pub partition_key: Option<CookiePartitionKey>,
    }
    impl DeleteCookiesParams {
        pub const METHOD: &'static str = "Network.deleteCookies";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DeleteCookiesReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DisableParams {
    }
    impl DisableParams {
        pub const METHOD: &'static str = "Network.disable";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DisableReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EmulateNetworkConditionsParams {
        #[serde(rename = "offline")]
        pub offline: bool,
        #[serde(rename = "latency")]
        pub latency: f64,
        #[serde(rename = "downloadThroughput")]
        pub download_throughput: f64,
        #[serde(rename = "uploadThroughput")]
        pub upload_throughput: f64,
        #[serde(rename = "connectionType", default, skip_serializing_if = "Option::is_none")]
        pub connection_type: Option<ConnectionType>,
        #[serde(rename = "packetLoss", default, skip_serializing_if = "Option::is_none")]
        pub packet_loss: Option<f64>,
        #[serde(rename = "packetQueueLength", default, skip_serializing_if = "Option::is_none")]
        pub packet_queue_length: Option<i64>,
        #[serde(rename = "packetReordering", default, skip_serializing_if = "Option::is_none")]
        pub packet_reordering: Option<bool>,
    }
    impl EmulateNetworkConditionsParams {
        pub const METHOD: &'static str = "Network.emulateNetworkConditions";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EmulateNetworkConditionsReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EmulateNetworkConditionsByRuleParams {
        #[serde(rename = "offline", default, skip_serializing_if = "Option::is_none")]
        pub offline: Option<bool>,
        #[serde(rename = "emulateOfflineServiceWorker", default, skip_serializing_if = "Option::is_none")]
        pub emulate_offline_service_worker: Option<bool>,
        #[serde(rename = "matchedNetworkConditions")]
        pub matched_network_conditions: Vec<NetworkConditions>,
    }
    impl EmulateNetworkConditionsByRuleParams {
        pub const METHOD: &'static str = "Network.emulateNetworkConditionsByRule";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EmulateNetworkConditionsByRuleReturns {
        #[serde(rename = "ruleIds")]
        pub rule_ids: Vec<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct OverrideNetworkStateParams {
        #[serde(rename = "offline")]
        pub offline: bool,
        #[serde(rename = "latency")]
        pub latency: f64,
        #[serde(rename = "downloadThroughput")]
        pub download_throughput: f64,
        #[serde(rename = "uploadThroughput")]
        pub upload_throughput: f64,
        #[serde(rename = "connectionType", default, skip_serializing_if = "Option::is_none")]
        pub connection_type: Option<ConnectionType>,
    }
    impl OverrideNetworkStateParams {
        pub const METHOD: &'static str = "Network.overrideNetworkState";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct OverrideNetworkStateReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EnableParams {
        #[serde(rename = "maxTotalBufferSize", default, skip_serializing_if = "Option::is_none")]
        pub max_total_buffer_size: Option<i64>,
        #[serde(rename = "maxResourceBufferSize", default, skip_serializing_if = "Option::is_none")]
        pub max_resource_buffer_size: Option<i64>,
        #[serde(rename = "maxPostDataSize", default, skip_serializing_if = "Option::is_none")]
        pub max_post_data_size: Option<i64>,
        #[serde(rename = "reportDirectSocketTraffic", default, skip_serializing_if = "Option::is_none")]
        pub report_direct_socket_traffic: Option<bool>,
        #[serde(rename = "enableDurableMessages", default, skip_serializing_if = "Option::is_none")]
        pub enable_durable_messages: Option<bool>,
    }
    impl EnableParams {
        pub const METHOD: &'static str = "Network.enable";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EnableReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ConfigureDurableMessagesParams {
        #[serde(rename = "maxTotalBufferSize", default, skip_serializing_if = "Option::is_none")]
        pub max_total_buffer_size: Option<i64>,
        #[serde(rename = "maxResourceBufferSize", default, skip_serializing_if = "Option::is_none")]
        pub max_resource_buffer_size: Option<i64>,
    }
    impl ConfigureDurableMessagesParams {
        pub const METHOD: &'static str = "Network.configureDurableMessages";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ConfigureDurableMessagesReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetAllCookiesParams {
    }
    impl GetAllCookiesParams {
        pub const METHOD: &'static str = "Network.getAllCookies";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetAllCookiesReturns {
        #[serde(rename = "cookies")]
        pub cookies: Vec<Cookie>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetCertificateParams {
        #[serde(rename = "origin")]
        pub origin: String,
    }
    impl GetCertificateParams {
        pub const METHOD: &'static str = "Network.getCertificate";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetCertificateReturns {
        #[serde(rename = "tableNames")]
        pub table_names: Vec<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetCookiesParams {
        #[serde(rename = "urls", default, skip_serializing_if = "Option::is_none")]
        pub urls: Option<Vec<String>>,
    }
    impl GetCookiesParams {
        pub const METHOD: &'static str = "Network.getCookies";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetCookiesReturns {
        #[serde(rename = "cookies")]
        pub cookies: Vec<Cookie>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetResponseBodyParams {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
    }
    impl GetResponseBodyParams {
        pub const METHOD: &'static str = "Network.getResponseBody";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetResponseBodyReturns {
        #[serde(rename = "body")]
        pub body: String,
        #[serde(rename = "base64Encoded")]
        pub base64_encoded: bool,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetRequestPostDataParams {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
    }
    impl GetRequestPostDataParams {
        pub const METHOD: &'static str = "Network.getRequestPostData";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetRequestPostDataReturns {
        #[serde(rename = "postData")]
        pub post_data: String,
        #[serde(rename = "base64Encoded")]
        pub base64_encoded: bool,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ReplayXHRParams {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
    }
    impl ReplayXHRParams {
        pub const METHOD: &'static str = "Network.replayXHR";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ReplayXHRReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SearchInResponseBodyParams {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "query")]
        pub query: String,
        #[serde(rename = "caseSensitive", default, skip_serializing_if = "Option::is_none")]
        pub case_sensitive: Option<bool>,
        #[serde(rename = "isRegex", default, skip_serializing_if = "Option::is_none")]
        pub is_regex: Option<bool>,
    }
    impl SearchInResponseBodyParams {
        pub const METHOD: &'static str = "Network.searchInResponseBody";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SearchInResponseBodyReturns {
        #[serde(rename = "result")]
        pub result: Vec<super::debugger::SearchMatch>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetBlockedURLsParams {
        #[serde(rename = "urlPatterns", default, skip_serializing_if = "Option::is_none")]
        pub url_patterns: Option<Vec<BlockPattern>>,
        #[serde(rename = "urls", default, skip_serializing_if = "Option::is_none")]
        pub urls: Option<Vec<String>>,
    }
    impl SetBlockedURLsParams {
        pub const METHOD: &'static str = "Network.setBlockedURLs";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetBlockedURLsReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetBypassServiceWorkerParams {
        #[serde(rename = "bypass")]
        pub bypass: bool,
    }
    impl SetBypassServiceWorkerParams {
        pub const METHOD: &'static str = "Network.setBypassServiceWorker";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetBypassServiceWorkerReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetCacheDisabledParams {
        #[serde(rename = "cacheDisabled")]
        pub cache_disabled: bool,
    }
    impl SetCacheDisabledParams {
        pub const METHOD: &'static str = "Network.setCacheDisabled";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetCacheDisabledReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetCookieParams {
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "value")]
        pub value: String,
        #[serde(rename = "url", default, skip_serializing_if = "Option::is_none")]
        pub url: Option<String>,
        #[serde(rename = "domain", default, skip_serializing_if = "Option::is_none")]
        pub domain: Option<String>,
        #[serde(rename = "path", default, skip_serializing_if = "Option::is_none")]
        pub path: Option<String>,
        #[serde(rename = "secure", default, skip_serializing_if = "Option::is_none")]
        pub secure: Option<bool>,
        #[serde(rename = "httpOnly", default, skip_serializing_if = "Option::is_none")]
        pub http_only: Option<bool>,
        #[serde(rename = "sameSite", default, skip_serializing_if = "Option::is_none")]
        pub same_site: Option<CookieSameSite>,
        #[serde(rename = "expires", default, skip_serializing_if = "Option::is_none")]
        pub expires: Option<TimeSinceEpoch>,
        #[serde(rename = "priority", default, skip_serializing_if = "Option::is_none")]
        pub priority: Option<CookiePriority>,
        #[serde(rename = "sourceScheme", default, skip_serializing_if = "Option::is_none")]
        pub source_scheme: Option<CookieSourceScheme>,
        #[serde(rename = "sourcePort", default, skip_serializing_if = "Option::is_none")]
        pub source_port: Option<i64>,
        #[serde(rename = "partitionKey", default, skip_serializing_if = "Option::is_none")]
        pub partition_key: Option<CookiePartitionKey>,
    }
    impl SetCookieParams {
        pub const METHOD: &'static str = "Network.setCookie";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetCookieReturns {
        #[serde(rename = "success")]
        pub success: bool,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetCookiesParams {
        #[serde(rename = "cookies")]
        pub cookies: Vec<CookieParam>,
    }
    impl SetCookiesParams {
        pub const METHOD: &'static str = "Network.setCookies";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetCookiesReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetExtraHTTPHeadersParams {
        #[serde(rename = "headers")]
        pub headers: Headers,
    }
    impl SetExtraHTTPHeadersParams {
        pub const METHOD: &'static str = "Network.setExtraHTTPHeaders";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetExtraHTTPHeadersReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetAttachDebugStackParams {
        #[serde(rename = "enabled")]
        pub enabled: bool,
    }
    impl SetAttachDebugStackParams {
        pub const METHOD: &'static str = "Network.setAttachDebugStack";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetAttachDebugStackReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetUserAgentOverrideParams {
        #[serde(rename = "userAgent")]
        pub user_agent: String,
        #[serde(rename = "acceptLanguage", default, skip_serializing_if = "Option::is_none")]
        pub accept_language: Option<String>,
        #[serde(rename = "platform", default, skip_serializing_if = "Option::is_none")]
        pub platform: Option<String>,
        #[serde(rename = "userAgentMetadata", default, skip_serializing_if = "Option::is_none")]
        pub user_agent_metadata: Option<super::emulation::UserAgentMetadata>,
    }
    impl SetUserAgentOverrideParams {
        pub const METHOD: &'static str = "Network.setUserAgentOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetUserAgentOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct StreamResourceContentParams {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
    }
    impl StreamResourceContentParams {
        pub const METHOD: &'static str = "Network.streamResourceContent";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct StreamResourceContentReturns {
        #[serde(rename = "bufferedData")]
        pub buffered_data: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetSecurityIsolationStatusParams {
        #[serde(rename = "frameId", default, skip_serializing_if = "Option::is_none")]
        pub frame_id: Option<super::page::FrameId>,
    }
    impl GetSecurityIsolationStatusParams {
        pub const METHOD: &'static str = "Network.getSecurityIsolationStatus";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetSecurityIsolationStatusReturns {
        #[serde(rename = "status")]
        pub status: SecurityIsolationStatus,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EnableReportingApiParams {
        #[serde(rename = "enable")]
        pub enable: bool,
    }
    impl EnableReportingApiParams {
        pub const METHOD: &'static str = "Network.enableReportingApi";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EnableReportingApiReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EnableDeviceBoundSessionsParams {
        #[serde(rename = "enable")]
        pub enable: bool,
    }
    impl EnableDeviceBoundSessionsParams {
        pub const METHOD: &'static str = "Network.enableDeviceBoundSessions";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EnableDeviceBoundSessionsReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DeleteDeviceBoundSessionParams {
        #[serde(rename = "key")]
        pub key: DeviceBoundSessionKey,
    }
    impl DeleteDeviceBoundSessionParams {
        pub const METHOD: &'static str = "Network.deleteDeviceBoundSession";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DeleteDeviceBoundSessionReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FetchSchemefulSiteParams {
        #[serde(rename = "origin")]
        pub origin: String,
    }
    impl FetchSchemefulSiteParams {
        pub const METHOD: &'static str = "Network.fetchSchemefulSite";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FetchSchemefulSiteReturns {
        #[serde(rename = "schemefulSite")]
        pub schemeful_site: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct LoadNetworkResourceParams {
        #[serde(rename = "frameId", default, skip_serializing_if = "Option::is_none")]
        pub frame_id: Option<super::page::FrameId>,
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "options")]
        pub options: LoadNetworkResourceOptions,
    }
    impl LoadNetworkResourceParams {
        pub const METHOD: &'static str = "Network.loadNetworkResource";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct LoadNetworkResourceReturns {
        #[serde(rename = "resource")]
        pub resource: LoadNetworkResourcePageResult,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetCookieControlsParams {
        #[serde(rename = "enableThirdPartyCookieRestriction")]
        pub enable_third_party_cookie_restriction: bool,
    }
    impl SetCookieControlsParams {
        pub const METHOD: &'static str = "Network.setCookieControls";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetCookieControlsReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DataReceivedEvent {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
        #[serde(rename = "dataLength")]
        pub data_length: i64,
        #[serde(rename = "encodedDataLength")]
        pub encoded_data_length: i64,
        #[serde(rename = "data", default, skip_serializing_if = "Option::is_none")]
        pub data: Option<String>,
    }
    impl DataReceivedEvent {
        pub const METHOD: &'static str = "Network.dataReceived";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EventSourceMessageReceivedEvent {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
        #[serde(rename = "eventName")]
        pub event_name: String,
        #[serde(rename = "eventId")]
        pub event_id: String,
        #[serde(rename = "data")]
        pub data: String,
    }
    impl EventSourceMessageReceivedEvent {
        pub const METHOD: &'static str = "Network.eventSourceMessageReceived";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct LoadingFailedEvent {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
        #[serde(rename = "type")]
        pub r#type: ResourceType,
        #[serde(rename = "errorText")]
        pub error_text: String,
        #[serde(rename = "canceled", default, skip_serializing_if = "Option::is_none")]
        pub canceled: Option<bool>,
        #[serde(rename = "blockedReason", default, skip_serializing_if = "Option::is_none")]
        pub blocked_reason: Option<BlockedReason>,
        #[serde(rename = "corsErrorStatus", default, skip_serializing_if = "Option::is_none")]
        pub cors_error_status: Option<CorsErrorStatus>,
    }
    impl LoadingFailedEvent {
        pub const METHOD: &'static str = "Network.loadingFailed";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct LoadingFinishedEvent {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
        #[serde(rename = "encodedDataLength")]
        pub encoded_data_length: f64,
        #[serde(rename = "encodedBodyLength", default, skip_serializing_if = "Option::is_none")]
        pub encoded_body_length: Option<f64>,
    }
    impl LoadingFinishedEvent {
        pub const METHOD: &'static str = "Network.loadingFinished";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RequestServedFromCacheEvent {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
    }
    impl RequestServedFromCacheEvent {
        pub const METHOD: &'static str = "Network.requestServedFromCache";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RequestWillBeSentEvent {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "loaderId")]
        pub loader_id: LoaderId,
        #[serde(rename = "documentURL")]
        pub document_url: String,
        #[serde(rename = "request")]
        pub request: Request,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
        #[serde(rename = "wallTime")]
        pub wall_time: TimeSinceEpoch,
        #[serde(rename = "initiator")]
        pub initiator: Initiator,
        #[serde(rename = "redirectHasExtraInfo")]
        pub redirect_has_extra_info: bool,
        #[serde(rename = "redirectResponse", default, skip_serializing_if = "Option::is_none")]
        pub redirect_response: Option<Response>,
        #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
        pub r#type: Option<ResourceType>,
        #[serde(rename = "frameId", default, skip_serializing_if = "Option::is_none")]
        pub frame_id: Option<super::page::FrameId>,
        #[serde(rename = "hasUserGesture", default, skip_serializing_if = "Option::is_none")]
        pub has_user_gesture: Option<bool>,
        #[serde(rename = "renderBlockingBehavior", default, skip_serializing_if = "Option::is_none")]
        pub render_blocking_behavior: Option<RenderBlockingBehavior>,
    }
    impl RequestWillBeSentEvent {
        pub const METHOD: &'static str = "Network.requestWillBeSent";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ResourceChangedPriorityEvent {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "newPriority")]
        pub new_priority: ResourcePriority,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
    }
    impl ResourceChangedPriorityEvent {
        pub const METHOD: &'static str = "Network.resourceChangedPriority";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SignedExchangeReceivedEvent {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "info")]
        pub info: SignedExchangeInfo,
    }
    impl SignedExchangeReceivedEvent {
        pub const METHOD: &'static str = "Network.signedExchangeReceived";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ResponseReceivedEvent {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "loaderId")]
        pub loader_id: LoaderId,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
        #[serde(rename = "type")]
        pub r#type: ResourceType,
        #[serde(rename = "response")]
        pub response: Response,
        #[serde(rename = "hasExtraInfo")]
        pub has_extra_info: bool,
        #[serde(rename = "frameId", default, skip_serializing_if = "Option::is_none")]
        pub frame_id: Option<super::page::FrameId>,
    }
    impl ResponseReceivedEvent {
        pub const METHOD: &'static str = "Network.responseReceived";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct WebSocketClosedEvent {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
    }
    impl WebSocketClosedEvent {
        pub const METHOD: &'static str = "Network.webSocketClosed";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct WebSocketCreatedEvent {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "initiator", default, skip_serializing_if = "Option::is_none")]
        pub initiator: Option<Initiator>,
    }
    impl WebSocketCreatedEvent {
        pub const METHOD: &'static str = "Network.webSocketCreated";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct WebSocketFrameErrorEvent {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
        #[serde(rename = "errorMessage")]
        pub error_message: String,
    }
    impl WebSocketFrameErrorEvent {
        pub const METHOD: &'static str = "Network.webSocketFrameError";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct WebSocketFrameReceivedEvent {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
        #[serde(rename = "response")]
        pub response: WebSocketFrame,
    }
    impl WebSocketFrameReceivedEvent {
        pub const METHOD: &'static str = "Network.webSocketFrameReceived";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct WebSocketFrameSentEvent {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
        #[serde(rename = "response")]
        pub response: WebSocketFrame,
    }
    impl WebSocketFrameSentEvent {
        pub const METHOD: &'static str = "Network.webSocketFrameSent";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct WebSocketHandshakeResponseReceivedEvent {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
        #[serde(rename = "response")]
        pub response: WebSocketResponse,
    }
    impl WebSocketHandshakeResponseReceivedEvent {
        pub const METHOD: &'static str = "Network.webSocketHandshakeResponseReceived";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct WebSocketWillSendHandshakeRequestEvent {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
        #[serde(rename = "wallTime")]
        pub wall_time: TimeSinceEpoch,
        #[serde(rename = "request")]
        pub request: WebSocketRequest,
    }
    impl WebSocketWillSendHandshakeRequestEvent {
        pub const METHOD: &'static str = "Network.webSocketWillSendHandshakeRequest";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct WebTransportCreatedEvent {
        #[serde(rename = "transportId")]
        pub transport_id: RequestId,
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
        #[serde(rename = "initiator", default, skip_serializing_if = "Option::is_none")]
        pub initiator: Option<Initiator>,
    }
    impl WebTransportCreatedEvent {
        pub const METHOD: &'static str = "Network.webTransportCreated";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct WebTransportConnectionEstablishedEvent {
        #[serde(rename = "transportId")]
        pub transport_id: RequestId,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
    }
    impl WebTransportConnectionEstablishedEvent {
        pub const METHOD: &'static str = "Network.webTransportConnectionEstablished";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct WebTransportClosedEvent {
        #[serde(rename = "transportId")]
        pub transport_id: RequestId,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
    }
    impl WebTransportClosedEvent {
        pub const METHOD: &'static str = "Network.webTransportClosed";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DirectTCPSocketCreatedEvent {
        #[serde(rename = "identifier")]
        pub identifier: RequestId,
        #[serde(rename = "remoteAddr")]
        pub remote_addr: String,
        #[serde(rename = "remotePort")]
        pub remote_port: i64,
        #[serde(rename = "options")]
        pub options: DirectTCPSocketOptions,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
        #[serde(rename = "initiator", default, skip_serializing_if = "Option::is_none")]
        pub initiator: Option<Initiator>,
    }
    impl DirectTCPSocketCreatedEvent {
        pub const METHOD: &'static str = "Network.directTCPSocketCreated";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DirectTCPSocketOpenedEvent {
        #[serde(rename = "identifier")]
        pub identifier: RequestId,
        #[serde(rename = "remoteAddr")]
        pub remote_addr: String,
        #[serde(rename = "remotePort")]
        pub remote_port: i64,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
        #[serde(rename = "localAddr", default, skip_serializing_if = "Option::is_none")]
        pub local_addr: Option<String>,
        #[serde(rename = "localPort", default, skip_serializing_if = "Option::is_none")]
        pub local_port: Option<i64>,
    }
    impl DirectTCPSocketOpenedEvent {
        pub const METHOD: &'static str = "Network.directTCPSocketOpened";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DirectTCPSocketAbortedEvent {
        #[serde(rename = "identifier")]
        pub identifier: RequestId,
        #[serde(rename = "errorMessage")]
        pub error_message: ErrorReason,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
    }
    impl DirectTCPSocketAbortedEvent {
        pub const METHOD: &'static str = "Network.directTCPSocketAborted";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DirectTCPSocketClosedEvent {
        #[serde(rename = "identifier")]
        pub identifier: RequestId,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
    }
    impl DirectTCPSocketClosedEvent {
        pub const METHOD: &'static str = "Network.directTCPSocketClosed";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DirectTCPSocketChunkSentEvent {
        #[serde(rename = "identifier")]
        pub identifier: RequestId,
        #[serde(rename = "data")]
        pub data: String,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
    }
    impl DirectTCPSocketChunkSentEvent {
        pub const METHOD: &'static str = "Network.directTCPSocketChunkSent";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DirectTCPSocketChunkReceivedEvent {
        #[serde(rename = "identifier")]
        pub identifier: RequestId,
        #[serde(rename = "data")]
        pub data: String,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
    }
    impl DirectTCPSocketChunkReceivedEvent {
        pub const METHOD: &'static str = "Network.directTCPSocketChunkReceived";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DirectUDPSocketJoinedMulticastGroupEvent {
        #[serde(rename = "identifier")]
        pub identifier: RequestId,
        #[serde(rename = "IPAddress")]
        pub ip_address: String,
    }
    impl DirectUDPSocketJoinedMulticastGroupEvent {
        pub const METHOD: &'static str = "Network.directUDPSocketJoinedMulticastGroup";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DirectUDPSocketLeftMulticastGroupEvent {
        #[serde(rename = "identifier")]
        pub identifier: RequestId,
        #[serde(rename = "IPAddress")]
        pub ip_address: String,
    }
    impl DirectUDPSocketLeftMulticastGroupEvent {
        pub const METHOD: &'static str = "Network.directUDPSocketLeftMulticastGroup";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DirectUDPSocketCreatedEvent {
        #[serde(rename = "identifier")]
        pub identifier: RequestId,
        #[serde(rename = "options")]
        pub options: DirectUDPSocketOptions,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
        #[serde(rename = "initiator", default, skip_serializing_if = "Option::is_none")]
        pub initiator: Option<Initiator>,
    }
    impl DirectUDPSocketCreatedEvent {
        pub const METHOD: &'static str = "Network.directUDPSocketCreated";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DirectUDPSocketOpenedEvent {
        #[serde(rename = "identifier")]
        pub identifier: RequestId,
        #[serde(rename = "localAddr")]
        pub local_addr: String,
        #[serde(rename = "localPort")]
        pub local_port: i64,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
        #[serde(rename = "remoteAddr", default, skip_serializing_if = "Option::is_none")]
        pub remote_addr: Option<String>,
        #[serde(rename = "remotePort", default, skip_serializing_if = "Option::is_none")]
        pub remote_port: Option<i64>,
    }
    impl DirectUDPSocketOpenedEvent {
        pub const METHOD: &'static str = "Network.directUDPSocketOpened";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DirectUDPSocketAbortedEvent {
        #[serde(rename = "identifier")]
        pub identifier: RequestId,
        #[serde(rename = "errorMessage")]
        pub error_message: ErrorReason,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
    }
    impl DirectUDPSocketAbortedEvent {
        pub const METHOD: &'static str = "Network.directUDPSocketAborted";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DirectUDPSocketClosedEvent {
        #[serde(rename = "identifier")]
        pub identifier: RequestId,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
    }
    impl DirectUDPSocketClosedEvent {
        pub const METHOD: &'static str = "Network.directUDPSocketClosed";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DirectUDPSocketChunkSentEvent {
        #[serde(rename = "identifier")]
        pub identifier: RequestId,
        #[serde(rename = "message")]
        pub message: DirectUDPMessage,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
    }
    impl DirectUDPSocketChunkSentEvent {
        pub const METHOD: &'static str = "Network.directUDPSocketChunkSent";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DirectUDPSocketChunkReceivedEvent {
        #[serde(rename = "identifier")]
        pub identifier: RequestId,
        #[serde(rename = "message")]
        pub message: DirectUDPMessage,
        #[serde(rename = "timestamp")]
        pub timestamp: MonotonicTime,
    }
    impl DirectUDPSocketChunkReceivedEvent {
        pub const METHOD: &'static str = "Network.directUDPSocketChunkReceived";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RequestWillBeSentExtraInfoEvent {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "associatedCookies")]
        pub associated_cookies: Vec<AssociatedCookie>,
        #[serde(rename = "headers")]
        pub headers: Headers,
        #[serde(rename = "connectTiming")]
        pub connect_timing: ConnectTiming,
        #[serde(rename = "deviceBoundSessionUsages", default, skip_serializing_if = "Option::is_none")]
        pub device_bound_session_usages: Option<Vec<DeviceBoundSessionWithUsage>>,
        #[serde(rename = "clientSecurityState", default, skip_serializing_if = "Option::is_none")]
        pub client_security_state: Option<ClientSecurityState>,
        #[serde(rename = "siteHasCookieInOtherPartition", default, skip_serializing_if = "Option::is_none")]
        pub site_has_cookie_in_other_partition: Option<bool>,
        #[serde(rename = "appliedNetworkConditionsId", default, skip_serializing_if = "Option::is_none")]
        pub applied_network_conditions_id: Option<String>,
    }
    impl RequestWillBeSentExtraInfoEvent {
        pub const METHOD: &'static str = "Network.requestWillBeSentExtraInfo";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ResponseReceivedExtraInfoEvent {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "blockedCookies")]
        pub blocked_cookies: Vec<BlockedSetCookieWithReason>,
        #[serde(rename = "headers")]
        pub headers: Headers,
        #[serde(rename = "resourceIPAddressSpace")]
        pub resource_ip_address_space: IPAddressSpace,
        #[serde(rename = "statusCode")]
        pub status_code: i64,
        #[serde(rename = "headersText", default, skip_serializing_if = "Option::is_none")]
        pub headers_text: Option<String>,
        #[serde(rename = "cookiePartitionKey", default, skip_serializing_if = "Option::is_none")]
        pub cookie_partition_key: Option<CookiePartitionKey>,
        #[serde(rename = "cookiePartitionKeyOpaque", default, skip_serializing_if = "Option::is_none")]
        pub cookie_partition_key_opaque: Option<bool>,
        #[serde(rename = "exemptedCookies", default, skip_serializing_if = "Option::is_none")]
        pub exempted_cookies: Option<Vec<ExemptedSetCookieWithReason>>,
    }
    impl ResponseReceivedExtraInfoEvent {
        pub const METHOD: &'static str = "Network.responseReceivedExtraInfo";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ResponseReceivedEarlyHintsEvent {
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "headers")]
        pub headers: Headers,
    }
    impl ResponseReceivedEarlyHintsEvent {
        pub const METHOD: &'static str = "Network.responseReceivedEarlyHints";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct TrustTokenOperationDoneEvent {
        #[serde(rename = "status")]
        pub status: String,
        #[serde(rename = "type")]
        pub r#type: TrustTokenOperationType,
        #[serde(rename = "requestId")]
        pub request_id: RequestId,
        #[serde(rename = "topLevelOrigin", default, skip_serializing_if = "Option::is_none")]
        pub top_level_origin: Option<String>,
        #[serde(rename = "issuerOrigin", default, skip_serializing_if = "Option::is_none")]
        pub issuer_origin: Option<String>,
        #[serde(rename = "issuedTokenCount", default, skip_serializing_if = "Option::is_none")]
        pub issued_token_count: Option<i64>,
    }
    impl TrustTokenOperationDoneEvent {
        pub const METHOD: &'static str = "Network.trustTokenOperationDone";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct PolicyUpdatedEvent {
    }
    impl PolicyUpdatedEvent {
        pub const METHOD: &'static str = "Network.policyUpdated";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ReportingApiReportAddedEvent {
        #[serde(rename = "report")]
        pub report: ReportingApiReport,
    }
    impl ReportingApiReportAddedEvent {
        pub const METHOD: &'static str = "Network.reportingApiReportAdded";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ReportingApiReportUpdatedEvent {
        #[serde(rename = "report")]
        pub report: ReportingApiReport,
    }
    impl ReportingApiReportUpdatedEvent {
        pub const METHOD: &'static str = "Network.reportingApiReportUpdated";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ReportingApiEndpointsChangedForOriginEvent {
        #[serde(rename = "origin")]
        pub origin: String,
        #[serde(rename = "endpoints")]
        pub endpoints: Vec<ReportingApiEndpoint>,
    }
    impl ReportingApiEndpointsChangedForOriginEvent {
        pub const METHOD: &'static str = "Network.reportingApiEndpointsChangedForOrigin";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DeviceBoundSessionsAddedEvent {
        #[serde(rename = "sessions")]
        pub sessions: Vec<DeviceBoundSession>,
    }
    impl DeviceBoundSessionsAddedEvent {
        pub const METHOD: &'static str = "Network.deviceBoundSessionsAdded";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DeviceBoundSessionEventOccurredEvent {
        #[serde(rename = "eventId")]
        pub event_id: DeviceBoundSessionEventId,
        #[serde(rename = "site")]
        pub site: String,
        #[serde(rename = "succeeded")]
        pub succeeded: bool,
        #[serde(rename = "sessionId", default, skip_serializing_if = "Option::is_none")]
        pub session_id: Option<String>,
        #[serde(rename = "creationEventDetails", default, skip_serializing_if = "Option::is_none")]
        pub creation_event_details: Option<CreationEventDetails>,
        #[serde(rename = "refreshEventDetails", default, skip_serializing_if = "Option::is_none")]
        pub refresh_event_details: Option<RefreshEventDetails>,
        #[serde(rename = "terminationEventDetails", default, skip_serializing_if = "Option::is_none")]
        pub termination_event_details: Option<TerminationEventDetails>,
        #[serde(rename = "challengeEventDetails", default, skip_serializing_if = "Option::is_none")]
        pub challenge_event_details: Option<ChallengeEventDetails>,
    }
    impl DeviceBoundSessionEventOccurredEvent {
        pub const METHOD: &'static str = "Network.deviceBoundSessionEventOccurred";
    }
}

pub mod page {
    #![allow(unused_imports)]
    pub type FrameId = String;
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum AdFrameType {
        #[serde(rename = "none")]
        None,
        #[serde(rename = "child")]
        Child,
        #[serde(rename = "root")]
        Root,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum AdFrameExplanation {
        #[serde(rename = "ParentIsAd")]
        ParentIsAd,
        #[serde(rename = "CreatedByAdScript")]
        CreatedByAdScript,
        #[serde(rename = "MatchedBlockingRule")]
        MatchedBlockingRule,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AdFrameStatus {
        #[serde(rename = "adFrameType")]
        pub ad_frame_type: AdFrameType,
        #[serde(rename = "explanations", default, skip_serializing_if = "Option::is_none")]
        pub explanations: Option<Vec<AdFrameExplanation>>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum SecureContextType {
        #[serde(rename = "Secure")]
        Secure,
        #[serde(rename = "SecureLocalhost")]
        SecureLocalhost,
        #[serde(rename = "InsecureScheme")]
        InsecureScheme,
        #[serde(rename = "InsecureAncestor")]
        InsecureAncestor,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum CrossOriginIsolatedContextType {
        #[serde(rename = "Isolated")]
        Isolated,
        #[serde(rename = "NotIsolated")]
        NotIsolated,
        #[serde(rename = "NotIsolatedFeatureDisabled")]
        NotIsolatedFeatureDisabled,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum GatedAPIFeatures {
        #[serde(rename = "SharedArrayBuffers")]
        SharedArrayBuffers,
        #[serde(rename = "SharedArrayBuffersTransferAllowed")]
        SharedArrayBuffersTransferAllowed,
        #[serde(rename = "PerformanceMeasureMemory")]
        PerformanceMeasureMemory,
        #[serde(rename = "PerformanceProfile")]
        PerformanceProfile,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum PermissionsPolicyFeature {
        #[serde(rename = "accelerometer")]
        Accelerometer,
        #[serde(rename = "all-screens-capture")]
        AllScreensCapture,
        #[serde(rename = "ambient-light-sensor")]
        AmbientLightSensor,
        #[serde(rename = "aria-notify")]
        AriaNotify,
        #[serde(rename = "autofill")]
        Autofill,
        #[serde(rename = "autoplay")]
        Autoplay,
        #[serde(rename = "bluetooth")]
        Bluetooth,
        #[serde(rename = "browsing-topics")]
        BrowsingTopics,
        #[serde(rename = "camera")]
        Camera,
        #[serde(rename = "captured-surface-control")]
        CapturedSurfaceControl,
        #[serde(rename = "ch-dpr")]
        ChDpr,
        #[serde(rename = "ch-device-memory")]
        ChDeviceMemory,
        #[serde(rename = "ch-downlink")]
        ChDownlink,
        #[serde(rename = "ch-ect")]
        ChEct,
        #[serde(rename = "ch-prefers-color-scheme")]
        ChPrefersColorScheme,
        #[serde(rename = "ch-prefers-reduced-motion")]
        ChPrefersReducedMotion,
        #[serde(rename = "ch-prefers-reduced-transparency")]
        ChPrefersReducedTransparency,
        #[serde(rename = "ch-rtt")]
        ChRtt,
        #[serde(rename = "ch-save-data")]
        ChSaveData,
        #[serde(rename = "ch-ua")]
        ChUa,
        #[serde(rename = "ch-ua-arch")]
        ChUaArch,
        #[serde(rename = "ch-ua-bitness")]
        ChUaBitness,
        #[serde(rename = "ch-ua-high-entropy-values")]
        ChUaHighEntropyValues,
        #[serde(rename = "ch-ua-platform")]
        ChUaPlatform,
        #[serde(rename = "ch-ua-model")]
        ChUaModel,
        #[serde(rename = "ch-ua-mobile")]
        ChUaMobile,
        #[serde(rename = "ch-ua-form-factors")]
        ChUaFormFactors,
        #[serde(rename = "ch-ua-full-version")]
        ChUaFullVersion,
        #[serde(rename = "ch-ua-full-version-list")]
        ChUaFullVersionList,
        #[serde(rename = "ch-ua-platform-version")]
        ChUaPlatformVersion,
        #[serde(rename = "ch-ua-wow64")]
        ChUaWow64,
        #[serde(rename = "ch-viewport-height")]
        ChViewportHeight,
        #[serde(rename = "ch-viewport-width")]
        ChViewportWidth,
        #[serde(rename = "ch-width")]
        ChWidth,
        #[serde(rename = "clipboard-read")]
        ClipboardRead,
        #[serde(rename = "clipboard-write")]
        ClipboardWrite,
        #[serde(rename = "compute-pressure")]
        ComputePressure,
        #[serde(rename = "controlled-frame")]
        ControlledFrame,
        #[serde(rename = "cross-origin-isolated")]
        CrossOriginIsolated,
        #[serde(rename = "deferred-fetch")]
        DeferredFetch,
        #[serde(rename = "deferred-fetch-minimal")]
        DeferredFetchMinimal,
        #[serde(rename = "device-attributes")]
        DeviceAttributes,
        #[serde(rename = "digital-credentials-create")]
        DigitalCredentialsCreate,
        #[serde(rename = "digital-credentials-get")]
        DigitalCredentialsGet,
        #[serde(rename = "direct-sockets")]
        DirectSockets,
        #[serde(rename = "direct-sockets-multicast")]
        DirectSocketsMulticast,
        #[serde(rename = "display-capture")]
        DisplayCapture,
        #[serde(rename = "document-domain")]
        DocumentDomain,
        #[serde(rename = "encrypted-media")]
        EncryptedMedia,
        #[serde(rename = "execution-while-out-of-viewport")]
        ExecutionWhileOutOfViewport,
        #[serde(rename = "execution-while-not-rendered")]
        ExecutionWhileNotRendered,
        #[serde(rename = "focus-without-user-activation")]
        FocusWithoutUserActivation,
        #[serde(rename = "fullscreen")]
        Fullscreen,
        #[serde(rename = "frobulate")]
        Frobulate,
        #[serde(rename = "gamepad")]
        Gamepad,
        #[serde(rename = "geolocation")]
        Geolocation,
        #[serde(rename = "gyroscope")]
        Gyroscope,
        #[serde(rename = "haptics")]
        Haptics,
        #[serde(rename = "hid")]
        Hid,
        #[serde(rename = "identity-credentials-get")]
        IdentityCredentialsGet,
        #[serde(rename = "idle-detection")]
        IdleDetection,
        #[serde(rename = "interest-cohort")]
        InterestCohort,
        #[serde(rename = "keyboard-map")]
        KeyboardMap,
        #[serde(rename = "language-detector")]
        LanguageDetector,
        #[serde(rename = "language-model")]
        LanguageModel,
        #[serde(rename = "local-fonts")]
        LocalFonts,
        #[serde(rename = "local-network")]
        LocalNetwork,
        #[serde(rename = "local-network-access")]
        LocalNetworkAccess,
        #[serde(rename = "loopback-network")]
        LoopbackNetwork,
        #[serde(rename = "magnetometer")]
        Magnetometer,
        #[serde(rename = "manual-text")]
        ManualText,
        #[serde(rename = "media-playback-while-not-visible")]
        MediaPlaybackWhileNotVisible,
        #[serde(rename = "microphone")]
        Microphone,
        #[serde(rename = "midi")]
        Midi,
        #[serde(rename = "on-device-speech-recognition")]
        OnDeviceSpeechRecognition,
        #[serde(rename = "otp-credentials")]
        OtpCredentials,
        #[serde(rename = "payment")]
        Payment,
        #[serde(rename = "picture-in-picture")]
        PictureInPicture,
        #[serde(rename = "private-state-token-issuance")]
        PrivateStateTokenIssuance,
        #[serde(rename = "private-state-token-redemption")]
        PrivateStateTokenRedemption,
        #[serde(rename = "publickey-credentials-create")]
        PublickeyCredentialsCreate,
        #[serde(rename = "publickey-credentials-get")]
        PublickeyCredentialsGet,
        #[serde(rename = "publickey-credentials-remote-client-data-json")]
        PublickeyCredentialsRemoteClientDataJson,
        #[serde(rename = "rewriter")]
        Rewriter,
        #[serde(rename = "screen-wake-lock")]
        ScreenWakeLock,
        #[serde(rename = "serial")]
        Serial,
        #[serde(rename = "smart-card")]
        SmartCard,
        #[serde(rename = "speaker-selection")]
        SpeakerSelection,
        #[serde(rename = "storage-access")]
        StorageAccess,
        #[serde(rename = "sub-apps")]
        SubApps,
        #[serde(rename = "summarizer")]
        Summarizer,
        #[serde(rename = "sync-xhr")]
        SyncXhr,
        #[serde(rename = "tools")]
        Tools,
        #[serde(rename = "translator")]
        Translator,
        #[serde(rename = "unload")]
        Unload,
        #[serde(rename = "usb")]
        Usb,
        #[serde(rename = "usb-unrestricted")]
        UsbUnrestricted,
        #[serde(rename = "vertical-scroll")]
        VerticalScroll,
        #[serde(rename = "web-app-installation")]
        WebAppInstallation,
        #[serde(rename = "webnn")]
        Webnn,
        #[serde(rename = "web-printing")]
        WebPrinting,
        #[serde(rename = "web-share")]
        WebShare,
        #[serde(rename = "window-management")]
        WindowManagement,
        #[serde(rename = "writer")]
        Writer,
        #[serde(rename = "xr-spatial-tracking")]
        XrSpatialTracking,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum PermissionsPolicyBlockReason {
        #[serde(rename = "Header")]
        Header,
        #[serde(rename = "IframeAttribute")]
        IframeAttribute,
        #[serde(rename = "InFencedFrameTree")]
        InFencedFrameTree,
        #[serde(rename = "InIsolatedApp")]
        InIsolatedApp,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct PermissionsPolicyBlockLocator {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
        #[serde(rename = "blockReason")]
        pub block_reason: PermissionsPolicyBlockReason,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct PermissionsPolicyFeatureState {
        #[serde(rename = "feature")]
        pub feature: PermissionsPolicyFeature,
        #[serde(rename = "allowed")]
        pub allowed: bool,
        #[serde(rename = "locator", default, skip_serializing_if = "Option::is_none")]
        pub locator: Option<PermissionsPolicyBlockLocator>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum OriginTrialTokenStatus {
        #[serde(rename = "Success")]
        Success,
        #[serde(rename = "NotSupported")]
        NotSupported,
        #[serde(rename = "Insecure")]
        Insecure,
        #[serde(rename = "Expired")]
        Expired,
        #[serde(rename = "WrongOrigin")]
        WrongOrigin,
        #[serde(rename = "InvalidSignature")]
        InvalidSignature,
        #[serde(rename = "Malformed")]
        Malformed,
        #[serde(rename = "WrongVersion")]
        WrongVersion,
        #[serde(rename = "FeatureDisabled")]
        FeatureDisabled,
        #[serde(rename = "TokenDisabled")]
        TokenDisabled,
        #[serde(rename = "FeatureDisabledForUser")]
        FeatureDisabledForUser,
        #[serde(rename = "UnknownTrial")]
        UnknownTrial,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum OriginTrialStatus {
        #[serde(rename = "Enabled")]
        Enabled,
        #[serde(rename = "ValidTokenNotProvided")]
        ValidTokenNotProvided,
        #[serde(rename = "OSNotSupported")]
        OSNotSupported,
        #[serde(rename = "TrialNotAllowed")]
        TrialNotAllowed,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum OriginTrialUsageRestriction {
        #[serde(rename = "None")]
        None,
        #[serde(rename = "Subset")]
        Subset,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct OriginTrialToken {
        #[serde(rename = "origin")]
        pub origin: String,
        #[serde(rename = "matchSubDomains")]
        pub match_sub_domains: bool,
        #[serde(rename = "trialName")]
        pub trial_name: String,
        #[serde(rename = "expiryTime")]
        pub expiry_time: super::network::TimeSinceEpoch,
        #[serde(rename = "isThirdParty")]
        pub is_third_party: bool,
        #[serde(rename = "usageRestriction")]
        pub usage_restriction: OriginTrialUsageRestriction,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct OriginTrialTokenWithStatus {
        #[serde(rename = "rawTokenText")]
        pub raw_token_text: String,
        #[serde(rename = "parsedToken", default, skip_serializing_if = "Option::is_none")]
        pub parsed_token: Option<OriginTrialToken>,
        #[serde(rename = "status")]
        pub status: OriginTrialTokenStatus,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct OriginTrial {
        #[serde(rename = "trialName")]
        pub trial_name: String,
        #[serde(rename = "status")]
        pub status: OriginTrialStatus,
        #[serde(rename = "tokensWithStatus")]
        pub tokens_with_status: Vec<OriginTrialTokenWithStatus>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SecurityOriginDetails {
        #[serde(rename = "isLocalhost")]
        pub is_localhost: bool,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct Frame {
        #[serde(rename = "id")]
        pub id: FrameId,
        #[serde(rename = "parentId", default, skip_serializing_if = "Option::is_none")]
        pub parent_id: Option<FrameId>,
        #[serde(rename = "loaderId")]
        pub loader_id: super::network::LoaderId,
        #[serde(rename = "name", default, skip_serializing_if = "Option::is_none")]
        pub name: Option<String>,
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "urlFragment", default, skip_serializing_if = "Option::is_none")]
        pub url_fragment: Option<String>,
        #[serde(rename = "domainAndRegistry")]
        pub domain_and_registry: String,
        #[serde(rename = "securityOrigin")]
        pub security_origin: String,
        #[serde(rename = "securityOriginDetails", default, skip_serializing_if = "Option::is_none")]
        pub security_origin_details: Option<SecurityOriginDetails>,
        #[serde(rename = "mimeType")]
        pub mime_type: String,
        #[serde(rename = "unreachableUrl", default, skip_serializing_if = "Option::is_none")]
        pub unreachable_url: Option<String>,
        #[serde(rename = "adFrameStatus", default, skip_serializing_if = "Option::is_none")]
        pub ad_frame_status: Option<AdFrameStatus>,
        #[serde(rename = "secureContextType")]
        pub secure_context_type: SecureContextType,
        #[serde(rename = "crossOriginIsolatedContextType")]
        pub cross_origin_isolated_context_type: CrossOriginIsolatedContextType,
        #[serde(rename = "gatedAPIFeatures")]
        pub gated_api_features: Vec<GatedAPIFeatures>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FrameResource {
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "type")]
        pub r#type: super::network::ResourceType,
        #[serde(rename = "mimeType")]
        pub mime_type: String,
        #[serde(rename = "lastModified", default, skip_serializing_if = "Option::is_none")]
        pub last_modified: Option<super::network::TimeSinceEpoch>,
        #[serde(rename = "contentSize", default, skip_serializing_if = "Option::is_none")]
        pub content_size: Option<f64>,
        #[serde(rename = "failed", default, skip_serializing_if = "Option::is_none")]
        pub failed: Option<bool>,
        #[serde(rename = "canceled", default, skip_serializing_if = "Option::is_none")]
        pub canceled: Option<bool>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FrameResourceTree {
        #[serde(rename = "frame")]
        pub frame: Frame,
        #[serde(rename = "childFrames", default, skip_serializing_if = "Option::is_none")]
        pub child_frames: Option<Vec<FrameResourceTree>>,
        #[serde(rename = "resources")]
        pub resources: Vec<FrameResource>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FrameTree {
        #[serde(rename = "frame")]
        pub frame: Frame,
        #[serde(rename = "childFrames", default, skip_serializing_if = "Option::is_none")]
        pub child_frames: Option<Vec<FrameTree>>,
    }
    pub type ScriptIdentifier = String;
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum TransitionType {
        #[serde(rename = "link")]
        Link,
        #[serde(rename = "typed")]
        Typed,
        #[serde(rename = "address_bar")]
        AddressBar,
        #[serde(rename = "auto_bookmark")]
        AutoBookmark,
        #[serde(rename = "auto_subframe")]
        AutoSubframe,
        #[serde(rename = "manual_subframe")]
        ManualSubframe,
        #[serde(rename = "generated")]
        Generated,
        #[serde(rename = "auto_toplevel")]
        AutoToplevel,
        #[serde(rename = "form_submit")]
        FormSubmit,
        #[serde(rename = "reload")]
        Reload,
        #[serde(rename = "keyword")]
        Keyword,
        #[serde(rename = "keyword_generated")]
        KeywordGenerated,
        #[serde(rename = "other")]
        Other,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct NavigationEntry {
        #[serde(rename = "id")]
        pub id: i64,
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "userTypedURL")]
        pub user_typed_url: String,
        #[serde(rename = "title")]
        pub title: String,
        #[serde(rename = "transitionType")]
        pub transition_type: TransitionType,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ScreencastFrameMetadata {
        #[serde(rename = "offsetTop")]
        pub offset_top: f64,
        #[serde(rename = "pageScaleFactor")]
        pub page_scale_factor: f64,
        #[serde(rename = "deviceWidth")]
        pub device_width: f64,
        #[serde(rename = "deviceHeight")]
        pub device_height: f64,
        #[serde(rename = "scrollOffsetX")]
        pub scroll_offset_x: f64,
        #[serde(rename = "scrollOffsetY")]
        pub scroll_offset_y: f64,
        #[serde(rename = "timestamp", default, skip_serializing_if = "Option::is_none")]
        pub timestamp: Option<super::network::TimeSinceEpoch>,
        #[serde(rename = "monotonicTimestamp", default, skip_serializing_if = "Option::is_none")]
        pub monotonic_timestamp: Option<super::network::MonotonicTime>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum DialogType {
        #[serde(rename = "alert")]
        Alert,
        #[serde(rename = "confirm")]
        Confirm,
        #[serde(rename = "prompt")]
        Prompt,
        #[serde(rename = "beforeunload")]
        Beforeunload,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AppManifestError {
        #[serde(rename = "message")]
        pub message: String,
        #[serde(rename = "critical")]
        pub critical: i64,
        #[serde(rename = "line")]
        pub line: i64,
        #[serde(rename = "column")]
        pub column: i64,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AppManifestParsedProperties {
        #[serde(rename = "scope")]
        pub scope: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct LayoutViewport {
        #[serde(rename = "pageX")]
        pub page_x: i64,
        #[serde(rename = "pageY")]
        pub page_y: i64,
        #[serde(rename = "clientWidth")]
        pub client_width: i64,
        #[serde(rename = "clientHeight")]
        pub client_height: i64,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct VisualViewport {
        #[serde(rename = "offsetX")]
        pub offset_x: f64,
        #[serde(rename = "offsetY")]
        pub offset_y: f64,
        #[serde(rename = "pageX")]
        pub page_x: f64,
        #[serde(rename = "pageY")]
        pub page_y: f64,
        #[serde(rename = "clientWidth")]
        pub client_width: f64,
        #[serde(rename = "clientHeight")]
        pub client_height: f64,
        #[serde(rename = "scale")]
        pub scale: f64,
        #[serde(rename = "zoom", default, skip_serializing_if = "Option::is_none")]
        pub zoom: Option<f64>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct Viewport {
        #[serde(rename = "x")]
        pub x: f64,
        #[serde(rename = "y")]
        pub y: f64,
        #[serde(rename = "width")]
        pub width: f64,
        #[serde(rename = "height")]
        pub height: f64,
        #[serde(rename = "scale")]
        pub scale: f64,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FontFamilies {
        #[serde(rename = "standard", default, skip_serializing_if = "Option::is_none")]
        pub standard: Option<String>,
        #[serde(rename = "fixed", default, skip_serializing_if = "Option::is_none")]
        pub fixed: Option<String>,
        #[serde(rename = "serif", default, skip_serializing_if = "Option::is_none")]
        pub serif: Option<String>,
        #[serde(rename = "sansSerif", default, skip_serializing_if = "Option::is_none")]
        pub sans_serif: Option<String>,
        #[serde(rename = "cursive", default, skip_serializing_if = "Option::is_none")]
        pub cursive: Option<String>,
        #[serde(rename = "fantasy", default, skip_serializing_if = "Option::is_none")]
        pub fantasy: Option<String>,
        #[serde(rename = "math", default, skip_serializing_if = "Option::is_none")]
        pub math: Option<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ScriptFontFamilies {
        #[serde(rename = "script")]
        pub script: String,
        #[serde(rename = "fontFamilies")]
        pub font_families: FontFamilies,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FontSizes {
        #[serde(rename = "standard", default, skip_serializing_if = "Option::is_none")]
        pub standard: Option<i64>,
        #[serde(rename = "fixed", default, skip_serializing_if = "Option::is_none")]
        pub fixed: Option<i64>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum ClientNavigationReason {
        #[serde(rename = "anchorClick")]
        AnchorClick,
        #[serde(rename = "formSubmissionGet")]
        FormSubmissionGet,
        #[serde(rename = "formSubmissionPost")]
        FormSubmissionPost,
        #[serde(rename = "httpHeaderRefresh")]
        HttpHeaderRefresh,
        #[serde(rename = "initialFrameNavigation")]
        InitialFrameNavigation,
        #[serde(rename = "metaTagRefresh")]
        MetaTagRefresh,
        #[serde(rename = "other")]
        Other,
        #[serde(rename = "pageBlockInterstitial")]
        PageBlockInterstitial,
        #[serde(rename = "reload")]
        Reload,
        #[serde(rename = "scriptInitiated")]
        ScriptInitiated,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum ClientNavigationDisposition {
        #[serde(rename = "currentTab")]
        CurrentTab,
        #[serde(rename = "newTab")]
        NewTab,
        #[serde(rename = "newWindow")]
        NewWindow,
        #[serde(rename = "download")]
        Download,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct InstallabilityErrorArgument {
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "value")]
        pub value: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct InstallabilityError {
        #[serde(rename = "errorId")]
        pub error_id: String,
        #[serde(rename = "errorArguments")]
        pub error_arguments: Vec<InstallabilityErrorArgument>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum ReferrerPolicy {
        #[serde(rename = "noReferrer")]
        NoReferrer,
        #[serde(rename = "noReferrerWhenDowngrade")]
        NoReferrerWhenDowngrade,
        #[serde(rename = "origin")]
        Origin,
        #[serde(rename = "originWhenCrossOrigin")]
        OriginWhenCrossOrigin,
        #[serde(rename = "sameOrigin")]
        SameOrigin,
        #[serde(rename = "strictOrigin")]
        StrictOrigin,
        #[serde(rename = "strictOriginWhenCrossOrigin")]
        StrictOriginWhenCrossOrigin,
        #[serde(rename = "unsafeUrl")]
        UnsafeUrl,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CompilationCacheParams {
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "eager", default, skip_serializing_if = "Option::is_none")]
        pub eager: Option<bool>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FileFilter {
        #[serde(rename = "name", default, skip_serializing_if = "Option::is_none")]
        pub name: Option<String>,
        #[serde(rename = "accepts", default, skip_serializing_if = "Option::is_none")]
        pub accepts: Option<Vec<String>>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FileHandler {
        #[serde(rename = "action")]
        pub action: String,
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "accepts", default, skip_serializing_if = "Option::is_none")]
        pub accepts: Option<Vec<FileFilter>>,
        #[serde(rename = "launchType")]
        pub launch_type: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ImageResource {
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "sizes", default, skip_serializing_if = "Option::is_none")]
        pub sizes: Option<String>,
        #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
        pub r#type: Option<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct LaunchHandler {
        #[serde(rename = "clientMode")]
        pub client_mode: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ProtocolHandler {
        #[serde(rename = "protocol")]
        pub protocol: String,
        #[serde(rename = "url")]
        pub url: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RelatedApplication {
        #[serde(rename = "id", default, skip_serializing_if = "Option::is_none")]
        pub id: Option<String>,
        #[serde(rename = "url")]
        pub url: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ScopeExtension {
        #[serde(rename = "origin")]
        pub origin: String,
        #[serde(rename = "hasOriginWildcard")]
        pub has_origin_wildcard: bool,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct Screenshot {
        #[serde(rename = "image")]
        pub image: ImageResource,
        #[serde(rename = "formFactor")]
        pub form_factor: String,
        #[serde(rename = "label", default, skip_serializing_if = "Option::is_none")]
        pub label: Option<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ShareTarget {
        #[serde(rename = "action")]
        pub action: String,
        #[serde(rename = "method")]
        pub method: String,
        #[serde(rename = "enctype")]
        pub enctype: String,
        #[serde(rename = "title", default, skip_serializing_if = "Option::is_none")]
        pub title: Option<String>,
        #[serde(rename = "text", default, skip_serializing_if = "Option::is_none")]
        pub text: Option<String>,
        #[serde(rename = "url", default, skip_serializing_if = "Option::is_none")]
        pub url: Option<String>,
        #[serde(rename = "files", default, skip_serializing_if = "Option::is_none")]
        pub files: Option<Vec<FileFilter>>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct Shortcut {
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "url")]
        pub url: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct WebAppManifest {
        #[serde(rename = "backgroundColor", default, skip_serializing_if = "Option::is_none")]
        pub background_color: Option<String>,
        #[serde(rename = "description", default, skip_serializing_if = "Option::is_none")]
        pub description: Option<String>,
        #[serde(rename = "dir", default, skip_serializing_if = "Option::is_none")]
        pub dir: Option<String>,
        #[serde(rename = "display", default, skip_serializing_if = "Option::is_none")]
        pub display: Option<String>,
        #[serde(rename = "displayOverrides", default, skip_serializing_if = "Option::is_none")]
        pub display_overrides: Option<Vec<String>>,
        #[serde(rename = "fileHandlers", default, skip_serializing_if = "Option::is_none")]
        pub file_handlers: Option<Vec<FileHandler>>,
        #[serde(rename = "icons", default, skip_serializing_if = "Option::is_none")]
        pub icons: Option<Vec<ImageResource>>,
        #[serde(rename = "id", default, skip_serializing_if = "Option::is_none")]
        pub id: Option<String>,
        #[serde(rename = "lang", default, skip_serializing_if = "Option::is_none")]
        pub lang: Option<String>,
        #[serde(rename = "launchHandler", default, skip_serializing_if = "Option::is_none")]
        pub launch_handler: Option<LaunchHandler>,
        #[serde(rename = "name", default, skip_serializing_if = "Option::is_none")]
        pub name: Option<String>,
        #[serde(rename = "orientation", default, skip_serializing_if = "Option::is_none")]
        pub orientation: Option<String>,
        #[serde(rename = "preferRelatedApplications", default, skip_serializing_if = "Option::is_none")]
        pub prefer_related_applications: Option<bool>,
        #[serde(rename = "protocolHandlers", default, skip_serializing_if = "Option::is_none")]
        pub protocol_handlers: Option<Vec<ProtocolHandler>>,
        #[serde(rename = "relatedApplications", default, skip_serializing_if = "Option::is_none")]
        pub related_applications: Option<Vec<RelatedApplication>>,
        #[serde(rename = "scope", default, skip_serializing_if = "Option::is_none")]
        pub scope: Option<String>,
        #[serde(rename = "scopeExtensions", default, skip_serializing_if = "Option::is_none")]
        pub scope_extensions: Option<Vec<ScopeExtension>>,
        #[serde(rename = "screenshots", default, skip_serializing_if = "Option::is_none")]
        pub screenshots: Option<Vec<Screenshot>>,
        #[serde(rename = "shareTarget", default, skip_serializing_if = "Option::is_none")]
        pub share_target: Option<ShareTarget>,
        #[serde(rename = "shortName", default, skip_serializing_if = "Option::is_none")]
        pub short_name: Option<String>,
        #[serde(rename = "shortcuts", default, skip_serializing_if = "Option::is_none")]
        pub shortcuts: Option<Vec<Shortcut>>,
        #[serde(rename = "startUrl", default, skip_serializing_if = "Option::is_none")]
        pub start_url: Option<String>,
        #[serde(rename = "themeColor", default, skip_serializing_if = "Option::is_none")]
        pub theme_color: Option<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SubApp {
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "scope")]
        pub scope: String,
        #[serde(rename = "manifestId")]
        pub manifest_id: String,
        #[serde(rename = "startUrl")]
        pub start_url: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum NavigationType {
        #[serde(rename = "Navigation")]
        Navigation,
        #[serde(rename = "BackForwardCacheRestore")]
        BackForwardCacheRestore,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum BackForwardCacheNotRestoredReason {
        #[serde(rename = "NotPrimaryMainFrame")]
        NotPrimaryMainFrame,
        #[serde(rename = "BackForwardCacheDisabled")]
        BackForwardCacheDisabled,
        #[serde(rename = "RelatedActiveContentsExist")]
        RelatedActiveContentsExist,
        #[serde(rename = "HTTPStatusNotOK")]
        HTTPStatusNotOK,
        #[serde(rename = "SchemeNotHTTPOrHTTPS")]
        SchemeNotHTTPOrHTTPS,
        #[serde(rename = "Loading")]
        Loading,
        #[serde(rename = "WasGrantedMediaAccess")]
        WasGrantedMediaAccess,
        #[serde(rename = "DisableForRenderFrameHostCalled")]
        DisableForRenderFrameHostCalled,
        #[serde(rename = "DomainNotAllowed")]
        DomainNotAllowed,
        #[serde(rename = "HTTPMethodNotGET")]
        HTTPMethodNotGET,
        #[serde(rename = "SubframeIsNavigating")]
        SubframeIsNavigating,
        #[serde(rename = "Timeout")]
        Timeout,
        #[serde(rename = "CacheLimit")]
        CacheLimit,
        #[serde(rename = "JavaScriptExecution")]
        JavaScriptExecution,
        #[serde(rename = "RendererProcessKilled")]
        RendererProcessKilled,
        #[serde(rename = "RendererProcessCrashed")]
        RendererProcessCrashed,
        #[serde(rename = "SchedulerTrackedFeatureUsed")]
        SchedulerTrackedFeatureUsed,
        #[serde(rename = "ConflictingBrowsingInstance")]
        ConflictingBrowsingInstance,
        #[serde(rename = "CacheFlushed")]
        CacheFlushed,
        #[serde(rename = "ServiceWorkerVersionActivation")]
        ServiceWorkerVersionActivation,
        #[serde(rename = "SessionRestored")]
        SessionRestored,
        #[serde(rename = "ServiceWorkerPostMessage")]
        ServiceWorkerPostMessage,
        #[serde(rename = "EnteredBackForwardCacheBeforeServiceWorkerHostAdded")]
        EnteredBackForwardCacheBeforeServiceWorkerHostAdded,
        #[serde(rename = "RenderFrameHostReused_SameSite")]
        RenderFrameHostReusedSameSite,
        #[serde(rename = "RenderFrameHostReused_CrossSite")]
        RenderFrameHostReusedCrossSite,
        #[serde(rename = "ServiceWorkerClaim")]
        ServiceWorkerClaim,
        #[serde(rename = "IgnoreEventAndEvict")]
        IgnoreEventAndEvict,
        #[serde(rename = "HaveInnerContents")]
        HaveInnerContents,
        #[serde(rename = "TimeoutPuttingInCache")]
        TimeoutPuttingInCache,
        #[serde(rename = "BackForwardCacheDisabledByLowMemory")]
        BackForwardCacheDisabledByLowMemory,
        #[serde(rename = "BackForwardCacheDisabledByCommandLine")]
        BackForwardCacheDisabledByCommandLine,
        #[serde(rename = "NetworkRequestDatapipeDrainedAsBytesConsumer")]
        NetworkRequestDatapipeDrainedAsBytesConsumer,
        #[serde(rename = "NetworkRequestRedirected")]
        NetworkRequestRedirected,
        #[serde(rename = "NetworkRequestTimeout")]
        NetworkRequestTimeout,
        #[serde(rename = "NetworkExceedsBufferLimit")]
        NetworkExceedsBufferLimit,
        #[serde(rename = "NavigationCancelledWhileRestoring")]
        NavigationCancelledWhileRestoring,
        #[serde(rename = "NotMostRecentNavigationEntry")]
        NotMostRecentNavigationEntry,
        #[serde(rename = "BackForwardCacheDisabledForPrerender")]
        BackForwardCacheDisabledForPrerender,
        #[serde(rename = "UserAgentOverrideDiffers")]
        UserAgentOverrideDiffers,
        #[serde(rename = "ForegroundCacheLimit")]
        ForegroundCacheLimit,
        #[serde(rename = "ForwardCacheDisabled")]
        ForwardCacheDisabled,
        #[serde(rename = "BrowsingInstanceNotSwapped")]
        BrowsingInstanceNotSwapped,
        #[serde(rename = "BackForwardCacheDisabledForDelegate")]
        BackForwardCacheDisabledForDelegate,
        #[serde(rename = "UnloadHandlerExistsInMainFrame")]
        UnloadHandlerExistsInMainFrame,
        #[serde(rename = "UnloadHandlerExistsInSubFrame")]
        UnloadHandlerExistsInSubFrame,
        #[serde(rename = "ServiceWorkerUnregistration")]
        ServiceWorkerUnregistration,
        #[serde(rename = "CacheControlNoStore")]
        CacheControlNoStore,
        #[serde(rename = "CacheControlNoStoreCookieModified")]
        CacheControlNoStoreCookieModified,
        #[serde(rename = "CacheControlNoStoreHTTPOnlyCookieModified")]
        CacheControlNoStoreHTTPOnlyCookieModified,
        #[serde(rename = "NoResponseHead")]
        NoResponseHead,
        #[serde(rename = "Unknown")]
        Unknown,
        #[serde(rename = "ActivationNavigationsDisallowedForBug1234857")]
        ActivationNavigationsDisallowedForBug1234857,
        #[serde(rename = "ErrorDocument")]
        ErrorDocument,
        #[serde(rename = "FencedFramesEmbedder")]
        FencedFramesEmbedder,
        #[serde(rename = "CookieDisabled")]
        CookieDisabled,
        #[serde(rename = "HTTPAuthRequired")]
        HTTPAuthRequired,
        #[serde(rename = "CookieFlushed")]
        CookieFlushed,
        #[serde(rename = "BroadcastChannelOnMessage")]
        BroadcastChannelOnMessage,
        #[serde(rename = "WebViewSettingsChanged")]
        WebViewSettingsChanged,
        #[serde(rename = "WebViewJavaScriptObjectChanged")]
        WebViewJavaScriptObjectChanged,
        #[serde(rename = "WebViewMessageListenerInjected")]
        WebViewMessageListenerInjected,
        #[serde(rename = "WebViewSafeBrowsingAllowlistChanged")]
        WebViewSafeBrowsingAllowlistChanged,
        #[serde(rename = "WebViewDocumentStartJavascriptChanged")]
        WebViewDocumentStartJavascriptChanged,
        #[serde(rename = "WebSocket")]
        WebSocket,
        #[serde(rename = "WebTransport")]
        WebTransport,
        #[serde(rename = "WebRTC")]
        WebRTC,
        #[serde(rename = "MainResourceHasCacheControlNoStore")]
        MainResourceHasCacheControlNoStore,
        #[serde(rename = "MainResourceHasCacheControlNoCache")]
        MainResourceHasCacheControlNoCache,
        #[serde(rename = "SubresourceHasCacheControlNoStore")]
        SubresourceHasCacheControlNoStore,
        #[serde(rename = "SubresourceHasCacheControlNoCache")]
        SubresourceHasCacheControlNoCache,
        #[serde(rename = "ContainsPlugins")]
        ContainsPlugins,
        #[serde(rename = "DocumentLoaded")]
        DocumentLoaded,
        #[serde(rename = "OutstandingNetworkRequestOthers")]
        OutstandingNetworkRequestOthers,
        #[serde(rename = "RequestedMIDIPermission")]
        RequestedMIDIPermission,
        #[serde(rename = "RequestedAudioCapturePermission")]
        RequestedAudioCapturePermission,
        #[serde(rename = "RequestedVideoCapturePermission")]
        RequestedVideoCapturePermission,
        #[serde(rename = "RequestedBackForwardCacheBlockedSensors")]
        RequestedBackForwardCacheBlockedSensors,
        #[serde(rename = "RequestedBackgroundWorkPermission")]
        RequestedBackgroundWorkPermission,
        #[serde(rename = "BroadcastChannel")]
        BroadcastChannel,
        #[serde(rename = "WebXR")]
        WebXR,
        #[serde(rename = "SharedWorker")]
        SharedWorker,
        #[serde(rename = "SharedWorkerMessage")]
        SharedWorkerMessage,
        #[serde(rename = "SharedWorkerWithNoActiveClient")]
        SharedWorkerWithNoActiveClient,
        #[serde(rename = "WebLocks")]
        WebLocks,
        #[serde(rename = "WebLocksContention")]
        WebLocksContention,
        #[serde(rename = "WebHID")]
        WebHID,
        #[serde(rename = "WebBluetooth")]
        WebBluetooth,
        #[serde(rename = "WebShare")]
        WebShare,
        #[serde(rename = "RequestedStorageAccessGrant")]
        RequestedStorageAccessGrant,
        #[serde(rename = "WebNfc")]
        WebNfc,
        #[serde(rename = "OutstandingNetworkRequestFetch")]
        OutstandingNetworkRequestFetch,
        #[serde(rename = "OutstandingNetworkRequestXHR")]
        OutstandingNetworkRequestXHR,
        #[serde(rename = "AppBanner")]
        AppBanner,
        #[serde(rename = "Printing")]
        Printing,
        #[serde(rename = "WebDatabase")]
        WebDatabase,
        #[serde(rename = "PictureInPicture")]
        PictureInPicture,
        #[serde(rename = "SpeechRecognizer")]
        SpeechRecognizer,
        #[serde(rename = "IdleManager")]
        IdleManager,
        #[serde(rename = "PaymentManager")]
        PaymentManager,
        #[serde(rename = "SpeechSynthesis")]
        SpeechSynthesis,
        #[serde(rename = "KeyboardLock")]
        KeyboardLock,
        #[serde(rename = "WebOTPService")]
        WebOTPService,
        #[serde(rename = "OutstandingNetworkRequestDirectSocket")]
        OutstandingNetworkRequestDirectSocket,
        #[serde(rename = "InjectedJavascript")]
        InjectedJavascript,
        #[serde(rename = "InjectedStyleSheet")]
        InjectedStyleSheet,
        #[serde(rename = "KeepaliveRequest")]
        KeepaliveRequest,
        #[serde(rename = "IndexedDBEvent")]
        IndexedDBEvent,
        #[serde(rename = "Dummy")]
        Dummy,
        #[serde(rename = "JsNetworkRequestReceivedCacheControlNoStoreResource")]
        JsNetworkRequestReceivedCacheControlNoStoreResource,
        #[serde(rename = "WebRTCUsedWithCCNS")]
        WebRTCUsedWithCCNS,
        #[serde(rename = "WebTransportUsedWithCCNS")]
        WebTransportUsedWithCCNS,
        #[serde(rename = "WebSocketUsedWithCCNS")]
        WebSocketUsedWithCCNS,
        #[serde(rename = "SmartCard")]
        SmartCard,
        #[serde(rename = "LiveMediaStreamTrack")]
        LiveMediaStreamTrack,
        #[serde(rename = "UnloadHandler")]
        UnloadHandler,
        #[serde(rename = "ParserAborted")]
        ParserAborted,
        #[serde(rename = "ContentSecurityHandler")]
        ContentSecurityHandler,
        #[serde(rename = "ContentWebAuthenticationAPI")]
        ContentWebAuthenticationAPI,
        #[serde(rename = "ContentFileChooser")]
        ContentFileChooser,
        #[serde(rename = "ContentSerial")]
        ContentSerial,
        #[serde(rename = "ContentFileSystemAccess")]
        ContentFileSystemAccess,
        #[serde(rename = "ContentMediaDevicesDispatcherHost")]
        ContentMediaDevicesDispatcherHost,
        #[serde(rename = "ContentWebBluetooth")]
        ContentWebBluetooth,
        #[serde(rename = "ContentWebUSB")]
        ContentWebUSB,
        #[serde(rename = "ContentMediaSessionService")]
        ContentMediaSessionService,
        #[serde(rename = "ContentScreenReader")]
        ContentScreenReader,
        #[serde(rename = "ContentDiscarded")]
        ContentDiscarded,
        #[serde(rename = "EmbedderPopupBlockerTabHelper")]
        EmbedderPopupBlockerTabHelper,
        #[serde(rename = "EmbedderSafeBrowsingTriggeredPopupBlocker")]
        EmbedderSafeBrowsingTriggeredPopupBlocker,
        #[serde(rename = "EmbedderSafeBrowsingThreatDetails")]
        EmbedderSafeBrowsingThreatDetails,
        #[serde(rename = "EmbedderAppBannerManager")]
        EmbedderAppBannerManager,
        #[serde(rename = "EmbedderDomDistillerViewerSource")]
        EmbedderDomDistillerViewerSource,
        #[serde(rename = "EmbedderDomDistillerSelfDeletingRequestDelegate")]
        EmbedderDomDistillerSelfDeletingRequestDelegate,
        #[serde(rename = "EmbedderOomInterventionTabHelper")]
        EmbedderOomInterventionTabHelper,
        #[serde(rename = "EmbedderOfflinePage")]
        EmbedderOfflinePage,
        #[serde(rename = "EmbedderChromePasswordManagerClientBindCredentialManager")]
        EmbedderChromePasswordManagerClientBindCredentialManager,
        #[serde(rename = "EmbedderPermissionRequestManager")]
        EmbedderPermissionRequestManager,
        #[serde(rename = "EmbedderModalDialog")]
        EmbedderModalDialog,
        #[serde(rename = "EmbedderExtensions")]
        EmbedderExtensions,
        #[serde(rename = "EmbedderExtensionMessaging")]
        EmbedderExtensionMessaging,
        #[serde(rename = "EmbedderExtensionMessagingForOpenPort")]
        EmbedderExtensionMessagingForOpenPort,
        #[serde(rename = "EmbedderExtensionSentMessageToCachedFrame")]
        EmbedderExtensionSentMessageToCachedFrame,
        #[serde(rename = "EmbedderExtensionFrame")]
        EmbedderExtensionFrame,
        #[serde(rename = "EmbedderPrivilegedWebContents")]
        EmbedderPrivilegedWebContents,
        #[serde(rename = "RequestedByWebViewClient")]
        RequestedByWebViewClient,
        #[serde(rename = "PostMessageByWebViewClient")]
        PostMessageByWebViewClient,
        #[serde(rename = "CacheControlNoStoreDeviceBoundSessionTerminated")]
        CacheControlNoStoreDeviceBoundSessionTerminated,
        #[serde(rename = "CacheLimitPrunedOnModerateMemoryPressure")]
        CacheLimitPrunedOnModerateMemoryPressure,
        #[serde(rename = "CacheLimitPrunedOnCriticalMemoryPressure")]
        CacheLimitPrunedOnCriticalMemoryPressure,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum BackForwardCacheNotRestoredReasonType {
        #[serde(rename = "SupportPending")]
        SupportPending,
        #[serde(rename = "PageSupportNeeded")]
        PageSupportNeeded,
        #[serde(rename = "Circumstantial")]
        Circumstantial,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct BackForwardCacheBlockingDetails {
        #[serde(rename = "url", default, skip_serializing_if = "Option::is_none")]
        pub url: Option<String>,
        #[serde(rename = "function", default, skip_serializing_if = "Option::is_none")]
        pub function: Option<String>,
        #[serde(rename = "lineNumber")]
        pub line_number: i64,
        #[serde(rename = "columnNumber")]
        pub column_number: i64,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct BackForwardCacheNotRestoredExplanation {
        #[serde(rename = "type")]
        pub r#type: BackForwardCacheNotRestoredReasonType,
        #[serde(rename = "reason")]
        pub reason: BackForwardCacheNotRestoredReason,
        #[serde(rename = "context", default, skip_serializing_if = "Option::is_none")]
        pub context: Option<String>,
        #[serde(rename = "details", default, skip_serializing_if = "Option::is_none")]
        pub details: Option<Vec<BackForwardCacheBlockingDetails>>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct BackForwardCacheNotRestoredExplanationTree {
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "explanations")]
        pub explanations: Vec<BackForwardCacheNotRestoredExplanation>,
        #[serde(rename = "children")]
        pub children: Vec<BackForwardCacheNotRestoredExplanationTree>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AddScriptToEvaluateOnLoadParams {
        #[serde(rename = "scriptSource")]
        pub script_source: String,
    }
    impl AddScriptToEvaluateOnLoadParams {
        pub const METHOD: &'static str = "Page.addScriptToEvaluateOnLoad";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AddScriptToEvaluateOnLoadReturns {
        #[serde(rename = "identifier")]
        pub identifier: ScriptIdentifier,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AddScriptToEvaluateOnNewDocumentParams {
        #[serde(rename = "source")]
        pub source: String,
        #[serde(rename = "worldName", default, skip_serializing_if = "Option::is_none")]
        pub world_name: Option<String>,
        #[serde(rename = "includeCommandLineAPI", default, skip_serializing_if = "Option::is_none")]
        pub include_command_line_api: Option<bool>,
        #[serde(rename = "runImmediately", default, skip_serializing_if = "Option::is_none")]
        pub run_immediately: Option<bool>,
    }
    impl AddScriptToEvaluateOnNewDocumentParams {
        pub const METHOD: &'static str = "Page.addScriptToEvaluateOnNewDocument";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AddScriptToEvaluateOnNewDocumentReturns {
        #[serde(rename = "identifier")]
        pub identifier: ScriptIdentifier,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct BringToFrontParams {
    }
    impl BringToFrontParams {
        pub const METHOD: &'static str = "Page.bringToFront";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct BringToFrontReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CaptureScreenshotParams {
        #[serde(rename = "format", default, skip_serializing_if = "Option::is_none")]
        pub format: Option<String>,
        #[serde(rename = "quality", default, skip_serializing_if = "Option::is_none")]
        pub quality: Option<i64>,
        #[serde(rename = "clip", default, skip_serializing_if = "Option::is_none")]
        pub clip: Option<Viewport>,
        #[serde(rename = "fromSurface", default, skip_serializing_if = "Option::is_none")]
        pub from_surface: Option<bool>,
        #[serde(rename = "captureBeyondViewport", default, skip_serializing_if = "Option::is_none")]
        pub capture_beyond_viewport: Option<bool>,
        #[serde(rename = "optimizeForSpeed", default, skip_serializing_if = "Option::is_none")]
        pub optimize_for_speed: Option<bool>,
    }
    impl CaptureScreenshotParams {
        pub const METHOD: &'static str = "Page.captureScreenshot";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CaptureScreenshotReturns {
        #[serde(rename = "data")]
        pub data: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CaptureSnapshotParams {
        #[serde(rename = "format", default, skip_serializing_if = "Option::is_none")]
        pub format: Option<String>,
    }
    impl CaptureSnapshotParams {
        pub const METHOD: &'static str = "Page.captureSnapshot";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CaptureSnapshotReturns {
        #[serde(rename = "data")]
        pub data: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearDeviceMetricsOverrideParams {
    }
    impl ClearDeviceMetricsOverrideParams {
        pub const METHOD: &'static str = "Page.clearDeviceMetricsOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearDeviceMetricsOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearDeviceOrientationOverrideParams {
    }
    impl ClearDeviceOrientationOverrideParams {
        pub const METHOD: &'static str = "Page.clearDeviceOrientationOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearDeviceOrientationOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearGeolocationOverrideParams {
    }
    impl ClearGeolocationOverrideParams {
        pub const METHOD: &'static str = "Page.clearGeolocationOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearGeolocationOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CreateIsolatedWorldParams {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
        #[serde(rename = "worldName", default, skip_serializing_if = "Option::is_none")]
        pub world_name: Option<String>,
        #[serde(rename = "grantUniveralAccess", default, skip_serializing_if = "Option::is_none")]
        pub grant_univeral_access: Option<bool>,
        #[serde(rename = "contentSecurityPolicy", default, skip_serializing_if = "Option::is_none")]
        pub content_security_policy: Option<String>,
    }
    impl CreateIsolatedWorldParams {
        pub const METHOD: &'static str = "Page.createIsolatedWorld";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CreateIsolatedWorldReturns {
        #[serde(rename = "executionContextId")]
        pub execution_context_id: super::runtime::ExecutionContextId,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DeleteCookieParams {
        #[serde(rename = "cookieName")]
        pub cookie_name: String,
        #[serde(rename = "url")]
        pub url: String,
    }
    impl DeleteCookieParams {
        pub const METHOD: &'static str = "Page.deleteCookie";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DeleteCookieReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DisableParams {
    }
    impl DisableParams {
        pub const METHOD: &'static str = "Page.disable";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DisableReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EnableParams {
        #[serde(rename = "enableFileChooserOpenedEvent", default, skip_serializing_if = "Option::is_none")]
        pub enable_file_chooser_opened_event: Option<bool>,
    }
    impl EnableParams {
        pub const METHOD: &'static str = "Page.enable";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EnableReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetAppManifestParams {
        #[serde(rename = "manifestId", default, skip_serializing_if = "Option::is_none")]
        pub manifest_id: Option<String>,
    }
    impl GetAppManifestParams {
        pub const METHOD: &'static str = "Page.getAppManifest";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetAppManifestReturns {
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "errors")]
        pub errors: Vec<AppManifestError>,
        #[serde(rename = "data", default, skip_serializing_if = "Option::is_none")]
        pub data: Option<String>,
        #[serde(rename = "parsed", default, skip_serializing_if = "Option::is_none")]
        pub parsed: Option<AppManifestParsedProperties>,
        #[serde(rename = "manifest")]
        pub manifest: WebAppManifest,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetInstallabilityErrorsParams {
    }
    impl GetInstallabilityErrorsParams {
        pub const METHOD: &'static str = "Page.getInstallabilityErrors";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetInstallabilityErrorsReturns {
        #[serde(rename = "installabilityErrors")]
        pub installability_errors: Vec<InstallabilityError>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetManifestIconsParams {
    }
    impl GetManifestIconsParams {
        pub const METHOD: &'static str = "Page.getManifestIcons";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetManifestIconsReturns {
        #[serde(rename = "primaryIcon", default, skip_serializing_if = "Option::is_none")]
        pub primary_icon: Option<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetAppIdParams {
    }
    impl GetAppIdParams {
        pub const METHOD: &'static str = "Page.getAppId";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetAppIdReturns {
        #[serde(rename = "appId", default, skip_serializing_if = "Option::is_none")]
        pub app_id: Option<String>,
        #[serde(rename = "recommendedId", default, skip_serializing_if = "Option::is_none")]
        pub recommended_id: Option<String>,
        #[serde(rename = "bundleId", default, skip_serializing_if = "Option::is_none")]
        pub bundle_id: Option<String>,
        #[serde(rename = "parentAppName", default, skip_serializing_if = "Option::is_none")]
        pub parent_app_name: Option<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetSubAppsParams {
    }
    impl GetSubAppsParams {
        pub const METHOD: &'static str = "Page.getSubApps";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetSubAppsReturns {
        #[serde(rename = "subApps")]
        pub sub_apps: Vec<SubApp>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetSiblingSubAppsParams {
    }
    impl GetSiblingSubAppsParams {
        pub const METHOD: &'static str = "Page.getSiblingSubApps";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetSiblingSubAppsReturns {
        #[serde(rename = "subApps")]
        pub sub_apps: Vec<SubApp>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetAdScriptAncestryParams {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
    }
    impl GetAdScriptAncestryParams {
        pub const METHOD: &'static str = "Page.getAdScriptAncestry";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetAdScriptAncestryReturns {
        #[serde(rename = "adScriptAncestry", default, skip_serializing_if = "Option::is_none")]
        pub ad_script_ancestry: Option<super::network::AdAncestry>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetSpellCheckCustomDictionaryParams {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
    }
    impl GetSpellCheckCustomDictionaryParams {
        pub const METHOD: &'static str = "Page.getSpellCheckCustomDictionary";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetSpellCheckCustomDictionaryReturns {
        #[serde(rename = "words")]
        pub words: Vec<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetFrameTreeParams {
    }
    impl GetFrameTreeParams {
        pub const METHOD: &'static str = "Page.getFrameTree";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetFrameTreeReturns {
        #[serde(rename = "frameTree")]
        pub frame_tree: FrameTree,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetLayoutMetricsParams {
    }
    impl GetLayoutMetricsParams {
        pub const METHOD: &'static str = "Page.getLayoutMetrics";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetLayoutMetricsReturns {
        #[serde(rename = "layoutViewport")]
        pub layout_viewport: LayoutViewport,
        #[serde(rename = "visualViewport")]
        pub visual_viewport: VisualViewport,
        #[serde(rename = "contentSize")]
        pub content_size: super::dom::Rect,
        #[serde(rename = "cssLayoutViewport")]
        pub css_layout_viewport: LayoutViewport,
        #[serde(rename = "cssVisualViewport")]
        pub css_visual_viewport: VisualViewport,
        #[serde(rename = "cssContentSize")]
        pub css_content_size: super::dom::Rect,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetNavigationHistoryParams {
    }
    impl GetNavigationHistoryParams {
        pub const METHOD: &'static str = "Page.getNavigationHistory";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetNavigationHistoryReturns {
        #[serde(rename = "currentIndex")]
        pub current_index: i64,
        #[serde(rename = "entries")]
        pub entries: Vec<NavigationEntry>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ResetNavigationHistoryParams {
    }
    impl ResetNavigationHistoryParams {
        pub const METHOD: &'static str = "Page.resetNavigationHistory";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ResetNavigationHistoryReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetResourceContentParams {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
        #[serde(rename = "url")]
        pub url: String,
    }
    impl GetResourceContentParams {
        pub const METHOD: &'static str = "Page.getResourceContent";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetResourceContentReturns {
        #[serde(rename = "content")]
        pub content: String,
        #[serde(rename = "base64Encoded")]
        pub base64_encoded: bool,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetResourceTreeParams {
    }
    impl GetResourceTreeParams {
        pub const METHOD: &'static str = "Page.getResourceTree";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetResourceTreeReturns {
        #[serde(rename = "frameTree")]
        pub frame_tree: FrameResourceTree,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct HandleJavaScriptDialogParams {
        #[serde(rename = "accept")]
        pub accept: bool,
        #[serde(rename = "promptText", default, skip_serializing_if = "Option::is_none")]
        pub prompt_text: Option<String>,
    }
    impl HandleJavaScriptDialogParams {
        pub const METHOD: &'static str = "Page.handleJavaScriptDialog";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct HandleJavaScriptDialogReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct NavigateParams {
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "referrer", default, skip_serializing_if = "Option::is_none")]
        pub referrer: Option<String>,
        #[serde(rename = "transitionType", default, skip_serializing_if = "Option::is_none")]
        pub transition_type: Option<TransitionType>,
        #[serde(rename = "frameId", default, skip_serializing_if = "Option::is_none")]
        pub frame_id: Option<FrameId>,
        #[serde(rename = "referrerPolicy", default, skip_serializing_if = "Option::is_none")]
        pub referrer_policy: Option<ReferrerPolicy>,
    }
    impl NavigateParams {
        pub const METHOD: &'static str = "Page.navigate";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct NavigateReturns {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
        #[serde(rename = "loaderId", default, skip_serializing_if = "Option::is_none")]
        pub loader_id: Option<super::network::LoaderId>,
        #[serde(rename = "errorText", default, skip_serializing_if = "Option::is_none")]
        pub error_text: Option<String>,
        #[serde(rename = "isDownload", default, skip_serializing_if = "Option::is_none")]
        pub is_download: Option<bool>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct NavigateToHistoryEntryParams {
        #[serde(rename = "entryId")]
        pub entry_id: i64,
    }
    impl NavigateToHistoryEntryParams {
        pub const METHOD: &'static str = "Page.navigateToHistoryEntry";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct NavigateToHistoryEntryReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct PrintToPDFParams {
        #[serde(rename = "landscape", default, skip_serializing_if = "Option::is_none")]
        pub landscape: Option<bool>,
        #[serde(rename = "displayHeaderFooter", default, skip_serializing_if = "Option::is_none")]
        pub display_header_footer: Option<bool>,
        #[serde(rename = "printBackground", default, skip_serializing_if = "Option::is_none")]
        pub print_background: Option<bool>,
        #[serde(rename = "scale", default, skip_serializing_if = "Option::is_none")]
        pub scale: Option<f64>,
        #[serde(rename = "paperWidth", default, skip_serializing_if = "Option::is_none")]
        pub paper_width: Option<f64>,
        #[serde(rename = "paperHeight", default, skip_serializing_if = "Option::is_none")]
        pub paper_height: Option<f64>,
        #[serde(rename = "marginTop", default, skip_serializing_if = "Option::is_none")]
        pub margin_top: Option<f64>,
        #[serde(rename = "marginBottom", default, skip_serializing_if = "Option::is_none")]
        pub margin_bottom: Option<f64>,
        #[serde(rename = "marginLeft", default, skip_serializing_if = "Option::is_none")]
        pub margin_left: Option<f64>,
        #[serde(rename = "marginRight", default, skip_serializing_if = "Option::is_none")]
        pub margin_right: Option<f64>,
        #[serde(rename = "pageRanges", default, skip_serializing_if = "Option::is_none")]
        pub page_ranges: Option<String>,
        #[serde(rename = "headerTemplate", default, skip_serializing_if = "Option::is_none")]
        pub header_template: Option<String>,
        #[serde(rename = "footerTemplate", default, skip_serializing_if = "Option::is_none")]
        pub footer_template: Option<String>,
        #[serde(rename = "preferCSSPageSize", default, skip_serializing_if = "Option::is_none")]
        pub prefer_css_page_size: Option<bool>,
        #[serde(rename = "transferMode", default, skip_serializing_if = "Option::is_none")]
        pub transfer_mode: Option<String>,
        #[serde(rename = "generateTaggedPDF", default, skip_serializing_if = "Option::is_none")]
        pub generate_tagged_pdf: Option<bool>,
        #[serde(rename = "generateDocumentOutline", default, skip_serializing_if = "Option::is_none")]
        pub generate_document_outline: Option<bool>,
    }
    impl PrintToPDFParams {
        pub const METHOD: &'static str = "Page.printToPDF";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct PrintToPDFReturns {
        #[serde(rename = "data")]
        pub data: String,
        #[serde(rename = "stream", default, skip_serializing_if = "Option::is_none")]
        pub stream: Option<super::io::StreamHandle>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ReloadParams {
        #[serde(rename = "ignoreCache", default, skip_serializing_if = "Option::is_none")]
        pub ignore_cache: Option<bool>,
        #[serde(rename = "scriptToEvaluateOnLoad", default, skip_serializing_if = "Option::is_none")]
        pub script_to_evaluate_on_load: Option<String>,
        #[serde(rename = "loaderId", default, skip_serializing_if = "Option::is_none")]
        pub loader_id: Option<super::network::LoaderId>,
    }
    impl ReloadParams {
        pub const METHOD: &'static str = "Page.reload";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ReloadReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RemoveScriptToEvaluateOnLoadParams {
        #[serde(rename = "identifier")]
        pub identifier: ScriptIdentifier,
    }
    impl RemoveScriptToEvaluateOnLoadParams {
        pub const METHOD: &'static str = "Page.removeScriptToEvaluateOnLoad";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RemoveScriptToEvaluateOnLoadReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RemoveScriptToEvaluateOnNewDocumentParams {
        #[serde(rename = "identifier")]
        pub identifier: ScriptIdentifier,
    }
    impl RemoveScriptToEvaluateOnNewDocumentParams {
        pub const METHOD: &'static str = "Page.removeScriptToEvaluateOnNewDocument";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RemoveScriptToEvaluateOnNewDocumentReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ScreencastFrameAckParams {
        #[serde(rename = "sessionId")]
        pub session_id: i64,
    }
    impl ScreencastFrameAckParams {
        pub const METHOD: &'static str = "Page.screencastFrameAck";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ScreencastFrameAckReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SearchInResourceParams {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "query")]
        pub query: String,
        #[serde(rename = "caseSensitive", default, skip_serializing_if = "Option::is_none")]
        pub case_sensitive: Option<bool>,
        #[serde(rename = "isRegex", default, skip_serializing_if = "Option::is_none")]
        pub is_regex: Option<bool>,
    }
    impl SearchInResourceParams {
        pub const METHOD: &'static str = "Page.searchInResource";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SearchInResourceReturns {
        #[serde(rename = "result")]
        pub result: Vec<super::debugger::SearchMatch>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetAdBlockingEnabledParams {
        #[serde(rename = "enabled")]
        pub enabled: bool,
    }
    impl SetAdBlockingEnabledParams {
        pub const METHOD: &'static str = "Page.setAdBlockingEnabled";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetAdBlockingEnabledReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetBypassCSPParams {
        #[serde(rename = "enabled")]
        pub enabled: bool,
    }
    impl SetBypassCSPParams {
        pub const METHOD: &'static str = "Page.setBypassCSP";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetBypassCSPReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetPermissionsPolicyStateParams {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
    }
    impl GetPermissionsPolicyStateParams {
        pub const METHOD: &'static str = "Page.getPermissionsPolicyState";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetPermissionsPolicyStateReturns {
        #[serde(rename = "states")]
        pub states: Vec<PermissionsPolicyFeatureState>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetOriginTrialsParams {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
    }
    impl GetOriginTrialsParams {
        pub const METHOD: &'static str = "Page.getOriginTrials";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetOriginTrialsReturns {
        #[serde(rename = "originTrials")]
        pub origin_trials: Vec<OriginTrial>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDeviceMetricsOverrideParams {
        #[serde(rename = "width")]
        pub width: i64,
        #[serde(rename = "height")]
        pub height: i64,
        #[serde(rename = "deviceScaleFactor")]
        pub device_scale_factor: f64,
        #[serde(rename = "mobile")]
        pub mobile: bool,
        #[serde(rename = "scale", default, skip_serializing_if = "Option::is_none")]
        pub scale: Option<f64>,
        #[serde(rename = "screenWidth", default, skip_serializing_if = "Option::is_none")]
        pub screen_width: Option<i64>,
        #[serde(rename = "screenHeight", default, skip_serializing_if = "Option::is_none")]
        pub screen_height: Option<i64>,
        #[serde(rename = "positionX", default, skip_serializing_if = "Option::is_none")]
        pub position_x: Option<i64>,
        #[serde(rename = "positionY", default, skip_serializing_if = "Option::is_none")]
        pub position_y: Option<i64>,
        #[serde(rename = "dontSetVisibleSize", default, skip_serializing_if = "Option::is_none")]
        pub dont_set_visible_size: Option<bool>,
        #[serde(rename = "screenOrientation", default, skip_serializing_if = "Option::is_none")]
        pub screen_orientation: Option<super::emulation::ScreenOrientation>,
        #[serde(rename = "viewport", default, skip_serializing_if = "Option::is_none")]
        pub viewport: Option<Viewport>,
    }
    impl SetDeviceMetricsOverrideParams {
        pub const METHOD: &'static str = "Page.setDeviceMetricsOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDeviceMetricsOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDeviceOrientationOverrideParams {
        #[serde(rename = "alpha")]
        pub alpha: f64,
        #[serde(rename = "beta")]
        pub beta: f64,
        #[serde(rename = "gamma")]
        pub gamma: f64,
    }
    impl SetDeviceOrientationOverrideParams {
        pub const METHOD: &'static str = "Page.setDeviceOrientationOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDeviceOrientationOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetFontFamiliesParams {
        #[serde(rename = "fontFamilies")]
        pub font_families: FontFamilies,
        #[serde(rename = "forScripts", default, skip_serializing_if = "Option::is_none")]
        pub for_scripts: Option<Vec<ScriptFontFamilies>>,
    }
    impl SetFontFamiliesParams {
        pub const METHOD: &'static str = "Page.setFontFamilies";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetFontFamiliesReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetFontSizesParams {
        #[serde(rename = "fontSizes")]
        pub font_sizes: FontSizes,
    }
    impl SetFontSizesParams {
        pub const METHOD: &'static str = "Page.setFontSizes";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetFontSizesReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDocumentContentParams {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
        #[serde(rename = "html")]
        pub html: String,
    }
    impl SetDocumentContentParams {
        pub const METHOD: &'static str = "Page.setDocumentContent";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDocumentContentReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDownloadBehaviorParams {
        #[serde(rename = "behavior")]
        pub behavior: String,
        #[serde(rename = "downloadPath", default, skip_serializing_if = "Option::is_none")]
        pub download_path: Option<String>,
    }
    impl SetDownloadBehaviorParams {
        pub const METHOD: &'static str = "Page.setDownloadBehavior";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDownloadBehaviorReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetGeolocationOverrideParams {
        #[serde(rename = "latitude", default, skip_serializing_if = "Option::is_none")]
        pub latitude: Option<f64>,
        #[serde(rename = "longitude", default, skip_serializing_if = "Option::is_none")]
        pub longitude: Option<f64>,
        #[serde(rename = "accuracy", default, skip_serializing_if = "Option::is_none")]
        pub accuracy: Option<f64>,
    }
    impl SetGeolocationOverrideParams {
        pub const METHOD: &'static str = "Page.setGeolocationOverride";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetGeolocationOverrideReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetLifecycleEventsEnabledParams {
        #[serde(rename = "enabled")]
        pub enabled: bool,
    }
    impl SetLifecycleEventsEnabledParams {
        pub const METHOD: &'static str = "Page.setLifecycleEventsEnabled";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetLifecycleEventsEnabledReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetTouchEmulationEnabledParams {
        #[serde(rename = "enabled")]
        pub enabled: bool,
        #[serde(rename = "configuration", default, skip_serializing_if = "Option::is_none")]
        pub configuration: Option<String>,
    }
    impl SetTouchEmulationEnabledParams {
        pub const METHOD: &'static str = "Page.setTouchEmulationEnabled";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetTouchEmulationEnabledReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct StartScreencastParams {
        #[serde(rename = "format", default, skip_serializing_if = "Option::is_none")]
        pub format: Option<String>,
        #[serde(rename = "quality", default, skip_serializing_if = "Option::is_none")]
        pub quality: Option<i64>,
        #[serde(rename = "maxWidth", default, skip_serializing_if = "Option::is_none")]
        pub max_width: Option<i64>,
        #[serde(rename = "maxHeight", default, skip_serializing_if = "Option::is_none")]
        pub max_height: Option<i64>,
        #[serde(rename = "everyNthFrame", default, skip_serializing_if = "Option::is_none")]
        pub every_nth_frame: Option<i64>,
        #[serde(rename = "maxFramesInFlight", default, skip_serializing_if = "Option::is_none")]
        pub max_frames_in_flight: Option<i64>,
        #[serde(rename = "sendLastFrame", default, skip_serializing_if = "Option::is_none")]
        pub send_last_frame: Option<bool>,
    }
    impl StartScreencastParams {
        pub const METHOD: &'static str = "Page.startScreencast";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct StartScreencastReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct StartScreenRecordingParams {
        #[serde(rename = "audio", default, skip_serializing_if = "Option::is_none")]
        pub audio: Option<bool>,
        #[serde(rename = "maxWidth", default, skip_serializing_if = "Option::is_none")]
        pub max_width: Option<i64>,
        #[serde(rename = "maxHeight", default, skip_serializing_if = "Option::is_none")]
        pub max_height: Option<i64>,
        #[serde(rename = "frameRate", default, skip_serializing_if = "Option::is_none")]
        pub frame_rate: Option<i64>,
    }
    impl StartScreenRecordingParams {
        pub const METHOD: &'static str = "Page.startScreenRecording";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct StartScreenRecordingReturns {
        #[serde(rename = "stream")]
        pub stream: super::io::StreamHandle,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct StopScreenRecordingParams {
    }
    impl StopScreenRecordingParams {
        pub const METHOD: &'static str = "Page.stopScreenRecording";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct StopScreenRecordingReturns {
        #[serde(rename = "stream")]
        pub stream: super::io::StreamHandle,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct StopLoadingParams {
    }
    impl StopLoadingParams {
        pub const METHOD: &'static str = "Page.stopLoading";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct StopLoadingReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CrashParams {
    }
    impl CrashParams {
        pub const METHOD: &'static str = "Page.crash";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CrashReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CloseParams {
    }
    impl CloseParams {
        pub const METHOD: &'static str = "Page.close";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CloseReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetWebLifecycleStateParams {
        #[serde(rename = "state")]
        pub state: String,
    }
    impl SetWebLifecycleStateParams {
        pub const METHOD: &'static str = "Page.setWebLifecycleState";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetWebLifecycleStateReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct StopScreencastParams {
    }
    impl StopScreencastParams {
        pub const METHOD: &'static str = "Page.stopScreencast";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct StopScreencastReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ProduceCompilationCacheParams {
        #[serde(rename = "scripts")]
        pub scripts: Vec<CompilationCacheParams>,
    }
    impl ProduceCompilationCacheParams {
        pub const METHOD: &'static str = "Page.produceCompilationCache";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ProduceCompilationCacheReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AddCompilationCacheParams {
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "data")]
        pub data: String,
    }
    impl AddCompilationCacheParams {
        pub const METHOD: &'static str = "Page.addCompilationCache";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AddCompilationCacheReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearCompilationCacheParams {
    }
    impl ClearCompilationCacheParams {
        pub const METHOD: &'static str = "Page.clearCompilationCache";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ClearCompilationCacheReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetSPCTransactionModeParams {
        #[serde(rename = "mode")]
        pub mode: String,
    }
    impl SetSPCTransactionModeParams {
        pub const METHOD: &'static str = "Page.setSPCTransactionMode";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetSPCTransactionModeReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetRPHRegistrationModeParams {
        #[serde(rename = "mode")]
        pub mode: String,
    }
    impl SetRPHRegistrationModeParams {
        pub const METHOD: &'static str = "Page.setRPHRegistrationMode";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetRPHRegistrationModeReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GenerateTestReportParams {
        #[serde(rename = "message")]
        pub message: String,
        #[serde(rename = "group", default, skip_serializing_if = "Option::is_none")]
        pub group: Option<String>,
    }
    impl GenerateTestReportParams {
        pub const METHOD: &'static str = "Page.generateTestReport";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GenerateTestReportReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct WaitForDebuggerParams {
    }
    impl WaitForDebuggerParams {
        pub const METHOD: &'static str = "Page.waitForDebugger";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct WaitForDebuggerReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetInterceptFileChooserDialogParams {
        #[serde(rename = "enabled")]
        pub enabled: bool,
        #[serde(rename = "cancel", default, skip_serializing_if = "Option::is_none")]
        pub cancel: Option<bool>,
    }
    impl SetInterceptFileChooserDialogParams {
        pub const METHOD: &'static str = "Page.setInterceptFileChooserDialog";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetInterceptFileChooserDialogReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetPrerenderingAllowedParams {
        #[serde(rename = "isAllowed")]
        pub is_allowed: bool,
    }
    impl SetPrerenderingAllowedParams {
        pub const METHOD: &'static str = "Page.setPrerenderingAllowed";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetPrerenderingAllowedReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetAnnotatedPageContentParams {
        #[serde(rename = "includeActionableInformation", default, skip_serializing_if = "Option::is_none")]
        pub include_actionable_information: Option<bool>,
    }
    impl GetAnnotatedPageContentParams {
        pub const METHOD: &'static str = "Page.getAnnotatedPageContent";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetAnnotatedPageContentReturns {
        #[serde(rename = "content")]
        pub content: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetInputVisualizationParams {
        #[serde(rename = "clicks", default, skip_serializing_if = "Option::is_none")]
        pub clicks: Option<bool>,
    }
    impl SetInputVisualizationParams {
        pub const METHOD: &'static str = "Page.setInputVisualization";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetInputVisualizationReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DomContentEventFiredEvent {
        #[serde(rename = "timestamp")]
        pub timestamp: super::network::MonotonicTime,
    }
    impl DomContentEventFiredEvent {
        pub const METHOD: &'static str = "Page.domContentEventFired";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FileChooserOpenedEvent {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
        #[serde(rename = "mode")]
        pub mode: String,
        #[serde(rename = "backendNodeId", default, skip_serializing_if = "Option::is_none")]
        pub backend_node_id: Option<super::dom::BackendNodeId>,
    }
    impl FileChooserOpenedEvent {
        pub const METHOD: &'static str = "Page.fileChooserOpened";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FrameAttachedEvent {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
        #[serde(rename = "parentFrameId")]
        pub parent_frame_id: FrameId,
        #[serde(rename = "stack", default, skip_serializing_if = "Option::is_none")]
        pub stack: Option<super::runtime::StackTrace>,
    }
    impl FrameAttachedEvent {
        pub const METHOD: &'static str = "Page.frameAttached";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FrameClearedScheduledNavigationEvent {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
    }
    impl FrameClearedScheduledNavigationEvent {
        pub const METHOD: &'static str = "Page.frameClearedScheduledNavigation";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FrameDetachedEvent {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
        #[serde(rename = "reason")]
        pub reason: String,
    }
    impl FrameDetachedEvent {
        pub const METHOD: &'static str = "Page.frameDetached";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FrameSubtreeWillBeDetachedEvent {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
    }
    impl FrameSubtreeWillBeDetachedEvent {
        pub const METHOD: &'static str = "Page.frameSubtreeWillBeDetached";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FrameNavigatedEvent {
        #[serde(rename = "frame")]
        pub frame: Frame,
        #[serde(rename = "type")]
        pub r#type: NavigationType,
    }
    impl FrameNavigatedEvent {
        pub const METHOD: &'static str = "Page.frameNavigated";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DocumentOpenedEvent {
        #[serde(rename = "frame")]
        pub frame: Frame,
    }
    impl DocumentOpenedEvent {
        pub const METHOD: &'static str = "Page.documentOpened";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FrameResizedEvent {
    }
    impl FrameResizedEvent {
        pub const METHOD: &'static str = "Page.frameResized";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FrameStartedNavigatingEvent {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "loaderId")]
        pub loader_id: super::network::LoaderId,
        #[serde(rename = "navigationType")]
        pub navigation_type: String,
    }
    impl FrameStartedNavigatingEvent {
        pub const METHOD: &'static str = "Page.frameStartedNavigating";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FrameRequestedNavigationEvent {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
        #[serde(rename = "reason")]
        pub reason: ClientNavigationReason,
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "disposition")]
        pub disposition: ClientNavigationDisposition,
    }
    impl FrameRequestedNavigationEvent {
        pub const METHOD: &'static str = "Page.frameRequestedNavigation";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FrameScheduledNavigationEvent {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
        #[serde(rename = "delay")]
        pub delay: f64,
        #[serde(rename = "reason")]
        pub reason: ClientNavigationReason,
        #[serde(rename = "url")]
        pub url: String,
    }
    impl FrameScheduledNavigationEvent {
        pub const METHOD: &'static str = "Page.frameScheduledNavigation";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FrameStartedLoadingEvent {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
    }
    impl FrameStartedLoadingEvent {
        pub const METHOD: &'static str = "Page.frameStartedLoading";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FrameStoppedLoadingEvent {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
    }
    impl FrameStoppedLoadingEvent {
        pub const METHOD: &'static str = "Page.frameStoppedLoading";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DownloadWillBeginEvent {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
        #[serde(rename = "guid")]
        pub guid: String,
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "suggestedFilename")]
        pub suggested_filename: String,
    }
    impl DownloadWillBeginEvent {
        pub const METHOD: &'static str = "Page.downloadWillBegin";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DownloadProgressEvent {
        #[serde(rename = "guid")]
        pub guid: String,
        #[serde(rename = "totalBytes")]
        pub total_bytes: f64,
        #[serde(rename = "receivedBytes")]
        pub received_bytes: f64,
        #[serde(rename = "state")]
        pub state: String,
    }
    impl DownloadProgressEvent {
        pub const METHOD: &'static str = "Page.downloadProgress";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct InterstitialHiddenEvent {
    }
    impl InterstitialHiddenEvent {
        pub const METHOD: &'static str = "Page.interstitialHidden";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct InterstitialShownEvent {
    }
    impl InterstitialShownEvent {
        pub const METHOD: &'static str = "Page.interstitialShown";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct JavascriptDialogClosedEvent {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
        #[serde(rename = "result")]
        pub result: bool,
        #[serde(rename = "userInput")]
        pub user_input: String,
    }
    impl JavascriptDialogClosedEvent {
        pub const METHOD: &'static str = "Page.javascriptDialogClosed";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct JavascriptDialogOpeningEvent {
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
        #[serde(rename = "message")]
        pub message: String,
        #[serde(rename = "type")]
        pub r#type: DialogType,
        #[serde(rename = "hasBrowserHandler")]
        pub has_browser_handler: bool,
        #[serde(rename = "defaultPrompt", default, skip_serializing_if = "Option::is_none")]
        pub default_prompt: Option<String>,
    }
    impl JavascriptDialogOpeningEvent {
        pub const METHOD: &'static str = "Page.javascriptDialogOpening";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct LifecycleEventEvent {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
        #[serde(rename = "loaderId")]
        pub loader_id: super::network::LoaderId,
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "timestamp")]
        pub timestamp: super::network::MonotonicTime,
    }
    impl LifecycleEventEvent {
        pub const METHOD: &'static str = "Page.lifecycleEvent";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct BackForwardCacheNotUsedEvent {
        #[serde(rename = "loaderId")]
        pub loader_id: super::network::LoaderId,
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
        #[serde(rename = "notRestoredExplanations")]
        pub not_restored_explanations: Vec<BackForwardCacheNotRestoredExplanation>,
        #[serde(rename = "notRestoredExplanationsTree", default, skip_serializing_if = "Option::is_none")]
        pub not_restored_explanations_tree: Option<BackForwardCacheNotRestoredExplanationTree>,
    }
    impl BackForwardCacheNotUsedEvent {
        pub const METHOD: &'static str = "Page.backForwardCacheNotUsed";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct LoadEventFiredEvent {
        #[serde(rename = "timestamp")]
        pub timestamp: super::network::MonotonicTime,
    }
    impl LoadEventFiredEvent {
        pub const METHOD: &'static str = "Page.loadEventFired";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct NavigatedWithinDocumentEvent {
        #[serde(rename = "frameId")]
        pub frame_id: FrameId,
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "navigationType")]
        pub navigation_type: String,
    }
    impl NavigatedWithinDocumentEvent {
        pub const METHOD: &'static str = "Page.navigatedWithinDocument";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ScreencastFrameEvent {
        #[serde(rename = "data")]
        pub data: String,
        #[serde(rename = "metadata")]
        pub metadata: ScreencastFrameMetadata,
        #[serde(rename = "sessionId")]
        pub session_id: i64,
    }
    impl ScreencastFrameEvent {
        pub const METHOD: &'static str = "Page.screencastFrame";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ScreencastVisibilityChangedEvent {
        #[serde(rename = "visible")]
        pub visible: bool,
    }
    impl ScreencastVisibilityChangedEvent {
        pub const METHOD: &'static str = "Page.screencastVisibilityChanged";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct WindowOpenEvent {
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "windowName")]
        pub window_name: String,
        #[serde(rename = "windowFeatures")]
        pub window_features: Vec<String>,
        #[serde(rename = "userGesture")]
        pub user_gesture: bool,
    }
    impl WindowOpenEvent {
        pub const METHOD: &'static str = "Page.windowOpen";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CompilationCacheProducedEvent {
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "data")]
        pub data: String,
    }
    impl CompilationCacheProducedEvent {
        pub const METHOD: &'static str = "Page.compilationCacheProduced";
    }
}

pub mod runtime {
    #![allow(unused_imports)]
    pub type ScriptId = String;
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SerializationOptions {
        #[serde(rename = "serialization")]
        pub serialization: String,
        #[serde(rename = "maxDepth", default, skip_serializing_if = "Option::is_none")]
        pub max_depth: Option<i64>,
        #[serde(rename = "additionalParameters", default, skip_serializing_if = "Option::is_none")]
        pub additional_parameters: Option<serde_json::Value>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DeepSerializedValue {
        #[serde(rename = "type")]
        pub r#type: String,
        #[serde(rename = "value", default, skip_serializing_if = "Option::is_none")]
        pub value: Option<serde_json::Value>,
        #[serde(rename = "objectId", default, skip_serializing_if = "Option::is_none")]
        pub object_id: Option<String>,
        #[serde(rename = "weakLocalObjectReference", default, skip_serializing_if = "Option::is_none")]
        pub weak_local_object_reference: Option<i64>,
    }
    pub type RemoteObjectId = String;
    pub type UnserializableValue = String;
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RemoteObject {
        #[serde(rename = "type")]
        pub r#type: String,
        #[serde(rename = "subtype", default, skip_serializing_if = "Option::is_none")]
        pub subtype: Option<String>,
        #[serde(rename = "className", default, skip_serializing_if = "Option::is_none")]
        pub class_name: Option<String>,
        #[serde(rename = "value", default, skip_serializing_if = "Option::is_none")]
        pub value: Option<serde_json::Value>,
        #[serde(rename = "unserializableValue", default, skip_serializing_if = "Option::is_none")]
        pub unserializable_value: Option<UnserializableValue>,
        #[serde(rename = "description", default, skip_serializing_if = "Option::is_none")]
        pub description: Option<String>,
        #[serde(rename = "deepSerializedValue", default, skip_serializing_if = "Option::is_none")]
        pub deep_serialized_value: Option<DeepSerializedValue>,
        #[serde(rename = "objectId", default, skip_serializing_if = "Option::is_none")]
        pub object_id: Option<RemoteObjectId>,
        #[serde(rename = "preview", default, skip_serializing_if = "Option::is_none")]
        pub preview: Option<ObjectPreview>,
        #[serde(rename = "customPreview", default, skip_serializing_if = "Option::is_none")]
        pub custom_preview: Option<CustomPreview>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CustomPreview {
        #[serde(rename = "header")]
        pub header: String,
        #[serde(rename = "bodyGetterId", default, skip_serializing_if = "Option::is_none")]
        pub body_getter_id: Option<RemoteObjectId>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ObjectPreview {
        #[serde(rename = "type")]
        pub r#type: String,
        #[serde(rename = "subtype", default, skip_serializing_if = "Option::is_none")]
        pub subtype: Option<String>,
        #[serde(rename = "description", default, skip_serializing_if = "Option::is_none")]
        pub description: Option<String>,
        #[serde(rename = "overflow")]
        pub overflow: bool,
        #[serde(rename = "properties")]
        pub properties: Vec<PropertyPreview>,
        #[serde(rename = "entries", default, skip_serializing_if = "Option::is_none")]
        pub entries: Option<Vec<EntryPreview>>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct PropertyPreview {
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "type")]
        pub r#type: String,
        #[serde(rename = "value", default, skip_serializing_if = "Option::is_none")]
        pub value: Option<String>,
        #[serde(rename = "valuePreview", default, skip_serializing_if = "Option::is_none")]
        pub value_preview: Option<ObjectPreview>,
        #[serde(rename = "subtype", default, skip_serializing_if = "Option::is_none")]
        pub subtype: Option<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EntryPreview {
        #[serde(rename = "key", default, skip_serializing_if = "Option::is_none")]
        pub key: Option<ObjectPreview>,
        #[serde(rename = "value")]
        pub value: ObjectPreview,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct PropertyDescriptor {
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "value", default, skip_serializing_if = "Option::is_none")]
        pub value: Option<RemoteObject>,
        #[serde(rename = "writable", default, skip_serializing_if = "Option::is_none")]
        pub writable: Option<bool>,
        #[serde(rename = "get", default, skip_serializing_if = "Option::is_none")]
        pub get: Option<RemoteObject>,
        #[serde(rename = "set", default, skip_serializing_if = "Option::is_none")]
        pub set: Option<RemoteObject>,
        #[serde(rename = "configurable")]
        pub configurable: bool,
        #[serde(rename = "enumerable")]
        pub enumerable: bool,
        #[serde(rename = "wasThrown", default, skip_serializing_if = "Option::is_none")]
        pub was_thrown: Option<bool>,
        #[serde(rename = "isOwn", default, skip_serializing_if = "Option::is_none")]
        pub is_own: Option<bool>,
        #[serde(rename = "symbol", default, skip_serializing_if = "Option::is_none")]
        pub symbol: Option<RemoteObject>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct InternalPropertyDescriptor {
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "value", default, skip_serializing_if = "Option::is_none")]
        pub value: Option<RemoteObject>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct PrivatePropertyDescriptor {
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "value", default, skip_serializing_if = "Option::is_none")]
        pub value: Option<RemoteObject>,
        #[serde(rename = "get", default, skip_serializing_if = "Option::is_none")]
        pub get: Option<RemoteObject>,
        #[serde(rename = "set", default, skip_serializing_if = "Option::is_none")]
        pub set: Option<RemoteObject>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CallArgument {
        #[serde(rename = "value", default, skip_serializing_if = "Option::is_none")]
        pub value: Option<serde_json::Value>,
        #[serde(rename = "unserializableValue", default, skip_serializing_if = "Option::is_none")]
        pub unserializable_value: Option<UnserializableValue>,
        #[serde(rename = "objectId", default, skip_serializing_if = "Option::is_none")]
        pub object_id: Option<RemoteObjectId>,
    }
    pub type ExecutionContextId = i64;
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ExecutionContextDescription {
        #[serde(rename = "id")]
        pub id: ExecutionContextId,
        #[serde(rename = "origin")]
        pub origin: String,
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "uniqueId")]
        pub unique_id: String,
        #[serde(rename = "auxData", default, skip_serializing_if = "Option::is_none")]
        pub aux_data: Option<serde_json::Value>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ExceptionDetails {
        #[serde(rename = "exceptionId")]
        pub exception_id: i64,
        #[serde(rename = "text")]
        pub text: String,
        #[serde(rename = "lineNumber")]
        pub line_number: i64,
        #[serde(rename = "columnNumber")]
        pub column_number: i64,
        #[serde(rename = "scriptId", default, skip_serializing_if = "Option::is_none")]
        pub script_id: Option<ScriptId>,
        #[serde(rename = "url", default, skip_serializing_if = "Option::is_none")]
        pub url: Option<String>,
        #[serde(rename = "stackTrace", default, skip_serializing_if = "Option::is_none")]
        pub stack_trace: Option<StackTrace>,
        #[serde(rename = "exception", default, skip_serializing_if = "Option::is_none")]
        pub exception: Option<RemoteObject>,
        #[serde(rename = "executionContextId", default, skip_serializing_if = "Option::is_none")]
        pub execution_context_id: Option<ExecutionContextId>,
        #[serde(rename = "exceptionMetaData", default, skip_serializing_if = "Option::is_none")]
        pub exception_meta_data: Option<serde_json::Value>,
    }
    pub type Timestamp = f64;
    pub type TimeDelta = f64;
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CallFrame {
        #[serde(rename = "functionName")]
        pub function_name: String,
        #[serde(rename = "scriptId")]
        pub script_id: ScriptId,
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "lineNumber")]
        pub line_number: i64,
        #[serde(rename = "columnNumber")]
        pub column_number: i64,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct StackTrace {
        #[serde(rename = "description", default, skip_serializing_if = "Option::is_none")]
        pub description: Option<String>,
        #[serde(rename = "callFrames")]
        pub call_frames: Vec<CallFrame>,
        #[serde(rename = "parent", default, skip_serializing_if = "Option::is_none")]
        pub parent: Option<Box<StackTrace>>,
        #[serde(rename = "parentId", default, skip_serializing_if = "Option::is_none")]
        pub parent_id: Option<StackTraceId>,
    }
    pub type UniqueDebuggerId = String;
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct StackTraceId {
        #[serde(rename = "id")]
        pub id: String,
        #[serde(rename = "debuggerId", default, skip_serializing_if = "Option::is_none")]
        pub debugger_id: Option<UniqueDebuggerId>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AwaitPromiseParams {
        #[serde(rename = "promiseObjectId")]
        pub promise_object_id: RemoteObjectId,
        #[serde(rename = "returnByValue", default, skip_serializing_if = "Option::is_none")]
        pub return_by_value: Option<bool>,
        #[serde(rename = "generatePreview", default, skip_serializing_if = "Option::is_none")]
        pub generate_preview: Option<bool>,
    }
    impl AwaitPromiseParams {
        pub const METHOD: &'static str = "Runtime.awaitPromise";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AwaitPromiseReturns {
        #[serde(rename = "result")]
        pub result: RemoteObject,
        #[serde(rename = "exceptionDetails", default, skip_serializing_if = "Option::is_none")]
        pub exception_details: Option<ExceptionDetails>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CallFunctionOnParams {
        #[serde(rename = "functionDeclaration")]
        pub function_declaration: String,
        #[serde(rename = "objectId", default, skip_serializing_if = "Option::is_none")]
        pub object_id: Option<RemoteObjectId>,
        #[serde(rename = "arguments", default, skip_serializing_if = "Option::is_none")]
        pub arguments: Option<Vec<CallArgument>>,
        #[serde(rename = "silent", default, skip_serializing_if = "Option::is_none")]
        pub silent: Option<bool>,
        #[serde(rename = "returnByValue", default, skip_serializing_if = "Option::is_none")]
        pub return_by_value: Option<bool>,
        #[serde(rename = "generatePreview", default, skip_serializing_if = "Option::is_none")]
        pub generate_preview: Option<bool>,
        #[serde(rename = "userGesture", default, skip_serializing_if = "Option::is_none")]
        pub user_gesture: Option<bool>,
        #[serde(rename = "awaitPromise", default, skip_serializing_if = "Option::is_none")]
        pub await_promise: Option<bool>,
        #[serde(rename = "executionContextId", default, skip_serializing_if = "Option::is_none")]
        pub execution_context_id: Option<ExecutionContextId>,
        #[serde(rename = "objectGroup", default, skip_serializing_if = "Option::is_none")]
        pub object_group: Option<String>,
        #[serde(rename = "throwOnSideEffect", default, skip_serializing_if = "Option::is_none")]
        pub throw_on_side_effect: Option<bool>,
        #[serde(rename = "uniqueContextId", default, skip_serializing_if = "Option::is_none")]
        pub unique_context_id: Option<String>,
        #[serde(rename = "serializationOptions", default, skip_serializing_if = "Option::is_none")]
        pub serialization_options: Option<SerializationOptions>,
    }
    impl CallFunctionOnParams {
        pub const METHOD: &'static str = "Runtime.callFunctionOn";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CallFunctionOnReturns {
        #[serde(rename = "result")]
        pub result: RemoteObject,
        #[serde(rename = "exceptionDetails", default, skip_serializing_if = "Option::is_none")]
        pub exception_details: Option<ExceptionDetails>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CompileScriptParams {
        #[serde(rename = "expression")]
        pub expression: String,
        #[serde(rename = "sourceURL")]
        pub source_url: String,
        #[serde(rename = "persistScript")]
        pub persist_script: bool,
        #[serde(rename = "executionContextId", default, skip_serializing_if = "Option::is_none")]
        pub execution_context_id: Option<ExecutionContextId>,
    }
    impl CompileScriptParams {
        pub const METHOD: &'static str = "Runtime.compileScript";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CompileScriptReturns {
        #[serde(rename = "scriptId", default, skip_serializing_if = "Option::is_none")]
        pub script_id: Option<ScriptId>,
        #[serde(rename = "exceptionDetails", default, skip_serializing_if = "Option::is_none")]
        pub exception_details: Option<ExceptionDetails>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DisableParams {
    }
    impl DisableParams {
        pub const METHOD: &'static str = "Runtime.disable";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DisableReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DiscardConsoleEntriesParams {
    }
    impl DiscardConsoleEntriesParams {
        pub const METHOD: &'static str = "Runtime.discardConsoleEntries";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DiscardConsoleEntriesReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EnableParams {
    }
    impl EnableParams {
        pub const METHOD: &'static str = "Runtime.enable";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EnableReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EvaluateParams {
        #[serde(rename = "expression")]
        pub expression: String,
        #[serde(rename = "objectGroup", default, skip_serializing_if = "Option::is_none")]
        pub object_group: Option<String>,
        #[serde(rename = "includeCommandLineAPI", default, skip_serializing_if = "Option::is_none")]
        pub include_command_line_api: Option<bool>,
        #[serde(rename = "silent", default, skip_serializing_if = "Option::is_none")]
        pub silent: Option<bool>,
        #[serde(rename = "contextId", default, skip_serializing_if = "Option::is_none")]
        pub context_id: Option<ExecutionContextId>,
        #[serde(rename = "returnByValue", default, skip_serializing_if = "Option::is_none")]
        pub return_by_value: Option<bool>,
        #[serde(rename = "generatePreview", default, skip_serializing_if = "Option::is_none")]
        pub generate_preview: Option<bool>,
        #[serde(rename = "userGesture", default, skip_serializing_if = "Option::is_none")]
        pub user_gesture: Option<bool>,
        #[serde(rename = "awaitPromise", default, skip_serializing_if = "Option::is_none")]
        pub await_promise: Option<bool>,
        #[serde(rename = "throwOnSideEffect", default, skip_serializing_if = "Option::is_none")]
        pub throw_on_side_effect: Option<bool>,
        #[serde(rename = "timeout", default, skip_serializing_if = "Option::is_none")]
        pub timeout: Option<TimeDelta>,
        #[serde(rename = "disableBreaks", default, skip_serializing_if = "Option::is_none")]
        pub disable_breaks: Option<bool>,
        #[serde(rename = "replMode", default, skip_serializing_if = "Option::is_none")]
        pub repl_mode: Option<bool>,
        #[serde(rename = "allowUnsafeEvalBlockedByCSP", default, skip_serializing_if = "Option::is_none")]
        pub allow_unsafe_eval_blocked_by_csp: Option<bool>,
        #[serde(rename = "uniqueContextId", default, skip_serializing_if = "Option::is_none")]
        pub unique_context_id: Option<String>,
        #[serde(rename = "serializationOptions", default, skip_serializing_if = "Option::is_none")]
        pub serialization_options: Option<SerializationOptions>,
    }
    impl EvaluateParams {
        pub const METHOD: &'static str = "Runtime.evaluate";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct EvaluateReturns {
        #[serde(rename = "result")]
        pub result: RemoteObject,
        #[serde(rename = "exceptionDetails", default, skip_serializing_if = "Option::is_none")]
        pub exception_details: Option<ExceptionDetails>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetIsolateIdParams {
    }
    impl GetIsolateIdParams {
        pub const METHOD: &'static str = "Runtime.getIsolateId";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetIsolateIdReturns {
        #[serde(rename = "id")]
        pub id: String,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetHeapUsageParams {
    }
    impl GetHeapUsageParams {
        pub const METHOD: &'static str = "Runtime.getHeapUsage";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetHeapUsageReturns {
        #[serde(rename = "usedSize")]
        pub used_size: f64,
        #[serde(rename = "totalSize")]
        pub total_size: f64,
        #[serde(rename = "embedderHeapUsedSize")]
        pub embedder_heap_used_size: f64,
        #[serde(rename = "backingStorageSize")]
        pub backing_storage_size: f64,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetPropertiesParams {
        #[serde(rename = "objectId")]
        pub object_id: RemoteObjectId,
        #[serde(rename = "ownProperties", default, skip_serializing_if = "Option::is_none")]
        pub own_properties: Option<bool>,
        #[serde(rename = "accessorPropertiesOnly", default, skip_serializing_if = "Option::is_none")]
        pub accessor_properties_only: Option<bool>,
        #[serde(rename = "generatePreview", default, skip_serializing_if = "Option::is_none")]
        pub generate_preview: Option<bool>,
        #[serde(rename = "nonIndexedPropertiesOnly", default, skip_serializing_if = "Option::is_none")]
        pub non_indexed_properties_only: Option<bool>,
    }
    impl GetPropertiesParams {
        pub const METHOD: &'static str = "Runtime.getProperties";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetPropertiesReturns {
        #[serde(rename = "result")]
        pub result: Vec<PropertyDescriptor>,
        #[serde(rename = "internalProperties", default, skip_serializing_if = "Option::is_none")]
        pub internal_properties: Option<Vec<InternalPropertyDescriptor>>,
        #[serde(rename = "privateProperties", default, skip_serializing_if = "Option::is_none")]
        pub private_properties: Option<Vec<PrivatePropertyDescriptor>>,
        #[serde(rename = "exceptionDetails", default, skip_serializing_if = "Option::is_none")]
        pub exception_details: Option<ExceptionDetails>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GlobalLexicalScopeNamesParams {
        #[serde(rename = "executionContextId", default, skip_serializing_if = "Option::is_none")]
        pub execution_context_id: Option<ExecutionContextId>,
    }
    impl GlobalLexicalScopeNamesParams {
        pub const METHOD: &'static str = "Runtime.globalLexicalScopeNames";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GlobalLexicalScopeNamesReturns {
        #[serde(rename = "names")]
        pub names: Vec<String>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct QueryObjectsParams {
        #[serde(rename = "prototypeObjectId")]
        pub prototype_object_id: RemoteObjectId,
        #[serde(rename = "objectGroup", default, skip_serializing_if = "Option::is_none")]
        pub object_group: Option<String>,
    }
    impl QueryObjectsParams {
        pub const METHOD: &'static str = "Runtime.queryObjects";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct QueryObjectsReturns {
        #[serde(rename = "objects")]
        pub objects: RemoteObject,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ReleaseObjectParams {
        #[serde(rename = "objectId")]
        pub object_id: RemoteObjectId,
    }
    impl ReleaseObjectParams {
        pub const METHOD: &'static str = "Runtime.releaseObject";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ReleaseObjectReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ReleaseObjectGroupParams {
        #[serde(rename = "objectGroup")]
        pub object_group: String,
    }
    impl ReleaseObjectGroupParams {
        pub const METHOD: &'static str = "Runtime.releaseObjectGroup";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ReleaseObjectGroupReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RunIfWaitingForDebuggerParams {
    }
    impl RunIfWaitingForDebuggerParams {
        pub const METHOD: &'static str = "Runtime.runIfWaitingForDebugger";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RunIfWaitingForDebuggerReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RunScriptParams {
        #[serde(rename = "scriptId")]
        pub script_id: ScriptId,
        #[serde(rename = "executionContextId", default, skip_serializing_if = "Option::is_none")]
        pub execution_context_id: Option<ExecutionContextId>,
        #[serde(rename = "objectGroup", default, skip_serializing_if = "Option::is_none")]
        pub object_group: Option<String>,
        #[serde(rename = "silent", default, skip_serializing_if = "Option::is_none")]
        pub silent: Option<bool>,
        #[serde(rename = "includeCommandLineAPI", default, skip_serializing_if = "Option::is_none")]
        pub include_command_line_api: Option<bool>,
        #[serde(rename = "returnByValue", default, skip_serializing_if = "Option::is_none")]
        pub return_by_value: Option<bool>,
        #[serde(rename = "generatePreview", default, skip_serializing_if = "Option::is_none")]
        pub generate_preview: Option<bool>,
        #[serde(rename = "awaitPromise", default, skip_serializing_if = "Option::is_none")]
        pub await_promise: Option<bool>,
    }
    impl RunScriptParams {
        pub const METHOD: &'static str = "Runtime.runScript";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RunScriptReturns {
        #[serde(rename = "result")]
        pub result: RemoteObject,
        #[serde(rename = "exceptionDetails", default, skip_serializing_if = "Option::is_none")]
        pub exception_details: Option<ExceptionDetails>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetAsyncCallStackDepthParams {
        #[serde(rename = "maxDepth")]
        pub max_depth: i64,
    }
    impl SetAsyncCallStackDepthParams {
        pub const METHOD: &'static str = "Runtime.setAsyncCallStackDepth";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetAsyncCallStackDepthReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetCustomObjectFormatterEnabledParams {
        #[serde(rename = "enabled")]
        pub enabled: bool,
    }
    impl SetCustomObjectFormatterEnabledParams {
        pub const METHOD: &'static str = "Runtime.setCustomObjectFormatterEnabled";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetCustomObjectFormatterEnabledReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetMaxCallStackSizeToCaptureParams {
        #[serde(rename = "size")]
        pub size: i64,
    }
    impl SetMaxCallStackSizeToCaptureParams {
        pub const METHOD: &'static str = "Runtime.setMaxCallStackSizeToCapture";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetMaxCallStackSizeToCaptureReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct TerminateExecutionParams {
    }
    impl TerminateExecutionParams {
        pub const METHOD: &'static str = "Runtime.terminateExecution";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct TerminateExecutionReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AddBindingParams {
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "executionContextId", default, skip_serializing_if = "Option::is_none")]
        pub execution_context_id: Option<ExecutionContextId>,
        #[serde(rename = "executionContextName", default, skip_serializing_if = "Option::is_none")]
        pub execution_context_name: Option<String>,
    }
    impl AddBindingParams {
        pub const METHOD: &'static str = "Runtime.addBinding";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AddBindingReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RemoveBindingParams {
        #[serde(rename = "name")]
        pub name: String,
    }
    impl RemoveBindingParams {
        pub const METHOD: &'static str = "Runtime.removeBinding";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RemoveBindingReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetExceptionDetailsParams {
        #[serde(rename = "errorObjectId")]
        pub error_object_id: RemoteObjectId,
    }
    impl GetExceptionDetailsParams {
        pub const METHOD: &'static str = "Runtime.getExceptionDetails";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetExceptionDetailsReturns {
        #[serde(rename = "exceptionDetails", default, skip_serializing_if = "Option::is_none")]
        pub exception_details: Option<ExceptionDetails>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct BindingCalledEvent {
        #[serde(rename = "name")]
        pub name: String,
        #[serde(rename = "payload")]
        pub payload: String,
        #[serde(rename = "executionContextId")]
        pub execution_context_id: ExecutionContextId,
    }
    impl BindingCalledEvent {
        pub const METHOD: &'static str = "Runtime.bindingCalled";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ConsoleAPICalledEvent {
        #[serde(rename = "type")]
        pub r#type: String,
        #[serde(rename = "args")]
        pub args: Vec<RemoteObject>,
        #[serde(rename = "executionContextId")]
        pub execution_context_id: ExecutionContextId,
        #[serde(rename = "timestamp")]
        pub timestamp: Timestamp,
        #[serde(rename = "stackTrace", default, skip_serializing_if = "Option::is_none")]
        pub stack_trace: Option<StackTrace>,
        #[serde(rename = "context", default, skip_serializing_if = "Option::is_none")]
        pub context: Option<String>,
    }
    impl ConsoleAPICalledEvent {
        pub const METHOD: &'static str = "Runtime.consoleAPICalled";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ExceptionRevokedEvent {
        #[serde(rename = "reason")]
        pub reason: String,
        #[serde(rename = "exceptionId")]
        pub exception_id: i64,
    }
    impl ExceptionRevokedEvent {
        pub const METHOD: &'static str = "Runtime.exceptionRevoked";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ExceptionThrownEvent {
        #[serde(rename = "timestamp")]
        pub timestamp: Timestamp,
        #[serde(rename = "exceptionDetails")]
        pub exception_details: ExceptionDetails,
    }
    impl ExceptionThrownEvent {
        pub const METHOD: &'static str = "Runtime.exceptionThrown";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ExecutionContextCreatedEvent {
        #[serde(rename = "context")]
        pub context: ExecutionContextDescription,
    }
    impl ExecutionContextCreatedEvent {
        pub const METHOD: &'static str = "Runtime.executionContextCreated";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ExecutionContextDestroyedEvent {
        #[serde(rename = "executionContextId")]
        pub execution_context_id: ExecutionContextId,
        #[serde(rename = "executionContextUniqueId")]
        pub execution_context_unique_id: String,
    }
    impl ExecutionContextDestroyedEvent {
        pub const METHOD: &'static str = "Runtime.executionContextDestroyed";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ExecutionContextsClearedEvent {
    }
    impl ExecutionContextsClearedEvent {
        pub const METHOD: &'static str = "Runtime.executionContextsCleared";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct InspectRequestedEvent {
        #[serde(rename = "object")]
        pub object: RemoteObject,
        #[serde(rename = "hints")]
        pub hints: serde_json::Value,
        #[serde(rename = "executionContextId", default, skip_serializing_if = "Option::is_none")]
        pub execution_context_id: Option<ExecutionContextId>,
    }
    impl InspectRequestedEvent {
        pub const METHOD: &'static str = "Runtime.inspectRequested";
    }
}

pub mod security {
    #![allow(unused_imports)]
    pub type CertificateId = i64;
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum MixedContentType {
        #[serde(rename = "blockable")]
        Blockable,
        #[serde(rename = "optionally-blockable")]
        OptionallyBlockable,
        #[serde(rename = "none")]
        None,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum SecurityState {
        #[serde(rename = "unknown")]
        Unknown,
        #[serde(rename = "neutral")]
        Neutral,
        #[serde(rename = "insecure")]
        Insecure,
        #[serde(rename = "secure")]
        Secure,
        #[serde(rename = "info")]
        Info,
        #[serde(rename = "insecure-broken")]
        InsecureBroken,
    }
}

pub mod target {
    #![allow(unused_imports)]
    pub type TargetID = String;
    pub type SessionID = String;
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct TargetInfo {
        #[serde(rename = "targetId")]
        pub target_id: TargetID,
        #[serde(rename = "type")]
        pub r#type: String,
        #[serde(rename = "title")]
        pub title: String,
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "attached")]
        pub attached: bool,
        #[serde(rename = "parentId", default, skip_serializing_if = "Option::is_none")]
        pub parent_id: Option<TargetID>,
        #[serde(rename = "openerId", default, skip_serializing_if = "Option::is_none")]
        pub opener_id: Option<TargetID>,
        #[serde(rename = "canAccessOpener")]
        pub can_access_opener: bool,
        #[serde(rename = "openerFrameId", default, skip_serializing_if = "Option::is_none")]
        pub opener_frame_id: Option<super::page::FrameId>,
        #[serde(rename = "parentFrameId", default, skip_serializing_if = "Option::is_none")]
        pub parent_frame_id: Option<super::page::FrameId>,
        #[serde(rename = "browserContextId", default, skip_serializing_if = "Option::is_none")]
        pub browser_context_id: Option<super::browser::BrowserContextID>,
        #[serde(rename = "subtype", default, skip_serializing_if = "Option::is_none")]
        pub subtype: Option<String>,
        #[serde(rename = "embedderData", default, skip_serializing_if = "Option::is_none")]
        pub embedder_data: Option<serde_json::Value>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct FilterEntry {
        #[serde(rename = "exclude", default, skip_serializing_if = "Option::is_none")]
        pub exclude: Option<bool>,
        #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
        pub r#type: Option<String>,
    }
    pub type TargetFilter = Vec<FilterEntry>;
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct RemoteLocation {
        #[serde(rename = "host")]
        pub host: String,
        #[serde(rename = "port")]
        pub port: i64,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub enum WindowState {
        #[serde(rename = "normal")]
        Normal,
        #[serde(rename = "minimized")]
        Minimized,
        #[serde(rename = "maximized")]
        Maximized,
        #[serde(rename = "fullscreen")]
        Fullscreen,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ActivateTargetParams {
        #[serde(rename = "targetId")]
        pub target_id: TargetID,
    }
    impl ActivateTargetParams {
        pub const METHOD: &'static str = "Target.activateTarget";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ActivateTargetReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AttachToTargetParams {
        #[serde(rename = "targetId")]
        pub target_id: TargetID,
        #[serde(rename = "flatten", default, skip_serializing_if = "Option::is_none")]
        pub flatten: Option<bool>,
    }
    impl AttachToTargetParams {
        pub const METHOD: &'static str = "Target.attachToTarget";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AttachToTargetReturns {
        #[serde(rename = "sessionId")]
        pub session_id: SessionID,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AttachToBrowserTargetParams {
    }
    impl AttachToBrowserTargetParams {
        pub const METHOD: &'static str = "Target.attachToBrowserTarget";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AttachToBrowserTargetReturns {
        #[serde(rename = "sessionId")]
        pub session_id: SessionID,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CloseTargetParams {
        #[serde(rename = "targetId")]
        pub target_id: TargetID,
    }
    impl CloseTargetParams {
        pub const METHOD: &'static str = "Target.closeTarget";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CloseTargetReturns {
        #[serde(rename = "success")]
        pub success: bool,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ExposeDevToolsProtocolParams {
        #[serde(rename = "targetId")]
        pub target_id: TargetID,
        #[serde(rename = "bindingName", default, skip_serializing_if = "Option::is_none")]
        pub binding_name: Option<String>,
        #[serde(rename = "inheritPermissions", default, skip_serializing_if = "Option::is_none")]
        pub inherit_permissions: Option<bool>,
    }
    impl ExposeDevToolsProtocolParams {
        pub const METHOD: &'static str = "Target.exposeDevToolsProtocol";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ExposeDevToolsProtocolReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CreateBrowserContextParams {
        #[serde(rename = "disposeOnDetach", default, skip_serializing_if = "Option::is_none")]
        pub dispose_on_detach: Option<bool>,
        #[serde(rename = "proxyServer", default, skip_serializing_if = "Option::is_none")]
        pub proxy_server: Option<String>,
        #[serde(rename = "proxyBypassList", default, skip_serializing_if = "Option::is_none")]
        pub proxy_bypass_list: Option<String>,
        #[serde(rename = "originsWithUniversalNetworkAccess", default, skip_serializing_if = "Option::is_none")]
        pub origins_with_universal_network_access: Option<Vec<String>>,
    }
    impl CreateBrowserContextParams {
        pub const METHOD: &'static str = "Target.createBrowserContext";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CreateBrowserContextReturns {
        #[serde(rename = "browserContextId")]
        pub browser_context_id: super::browser::BrowserContextID,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetBrowserContextsParams {
    }
    impl GetBrowserContextsParams {
        pub const METHOD: &'static str = "Target.getBrowserContexts";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetBrowserContextsReturns {
        #[serde(rename = "browserContextIds")]
        pub browser_context_ids: Vec<super::browser::BrowserContextID>,
        #[serde(rename = "defaultBrowserContextId", default, skip_serializing_if = "Option::is_none")]
        pub default_browser_context_id: Option<super::browser::BrowserContextID>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CreateTargetParams {
        #[serde(rename = "url")]
        pub url: String,
        #[serde(rename = "left", default, skip_serializing_if = "Option::is_none")]
        pub left: Option<i64>,
        #[serde(rename = "top", default, skip_serializing_if = "Option::is_none")]
        pub top: Option<i64>,
        #[serde(rename = "width", default, skip_serializing_if = "Option::is_none")]
        pub width: Option<i64>,
        #[serde(rename = "height", default, skip_serializing_if = "Option::is_none")]
        pub height: Option<i64>,
        #[serde(rename = "windowState", default, skip_serializing_if = "Option::is_none")]
        pub window_state: Option<WindowState>,
        #[serde(rename = "browserContextId", default, skip_serializing_if = "Option::is_none")]
        pub browser_context_id: Option<super::browser::BrowserContextID>,
        #[serde(rename = "enableBeginFrameControl", default, skip_serializing_if = "Option::is_none")]
        pub enable_begin_frame_control: Option<bool>,
        #[serde(rename = "newWindow", default, skip_serializing_if = "Option::is_none")]
        pub new_window: Option<bool>,
        #[serde(rename = "background", default, skip_serializing_if = "Option::is_none")]
        pub background: Option<bool>,
        #[serde(rename = "forTab", default, skip_serializing_if = "Option::is_none")]
        pub for_tab: Option<bool>,
        #[serde(rename = "hidden", default, skip_serializing_if = "Option::is_none")]
        pub hidden: Option<bool>,
        #[serde(rename = "focus", default, skip_serializing_if = "Option::is_none")]
        pub focus: Option<bool>,
    }
    impl CreateTargetParams {
        pub const METHOD: &'static str = "Target.createTarget";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct CreateTargetReturns {
        #[serde(rename = "targetId")]
        pub target_id: TargetID,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DetachFromTargetParams {
        #[serde(rename = "sessionId", default, skip_serializing_if = "Option::is_none")]
        pub session_id: Option<SessionID>,
        #[serde(rename = "targetId", default, skip_serializing_if = "Option::is_none")]
        pub target_id: Option<TargetID>,
    }
    impl DetachFromTargetParams {
        pub const METHOD: &'static str = "Target.detachFromTarget";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DetachFromTargetReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DisposeBrowserContextParams {
        #[serde(rename = "browserContextId")]
        pub browser_context_id: super::browser::BrowserContextID,
    }
    impl DisposeBrowserContextParams {
        pub const METHOD: &'static str = "Target.disposeBrowserContext";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DisposeBrowserContextReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetTargetInfoParams {
        #[serde(rename = "targetId", default, skip_serializing_if = "Option::is_none")]
        pub target_id: Option<TargetID>,
    }
    impl GetTargetInfoParams {
        pub const METHOD: &'static str = "Target.getTargetInfo";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetTargetInfoReturns {
        #[serde(rename = "targetInfo")]
        pub target_info: TargetInfo,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetTargetsParams {
        #[serde(rename = "filter", default, skip_serializing_if = "Option::is_none")]
        pub filter: Option<TargetFilter>,
    }
    impl GetTargetsParams {
        pub const METHOD: &'static str = "Target.getTargets";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetTargetsReturns {
        #[serde(rename = "targetInfos")]
        pub target_infos: Vec<TargetInfo>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SendMessageToTargetParams {
        #[serde(rename = "message")]
        pub message: String,
        #[serde(rename = "sessionId", default, skip_serializing_if = "Option::is_none")]
        pub session_id: Option<SessionID>,
        #[serde(rename = "targetId", default, skip_serializing_if = "Option::is_none")]
        pub target_id: Option<TargetID>,
    }
    impl SendMessageToTargetParams {
        pub const METHOD: &'static str = "Target.sendMessageToTarget";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SendMessageToTargetReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetAutoAttachParams {
        #[serde(rename = "autoAttach")]
        pub auto_attach: bool,
        #[serde(rename = "waitForDebuggerOnStart")]
        pub wait_for_debugger_on_start: bool,
        #[serde(rename = "flatten", default, skip_serializing_if = "Option::is_none")]
        pub flatten: Option<bool>,
        #[serde(rename = "filter", default, skip_serializing_if = "Option::is_none")]
        pub filter: Option<TargetFilter>,
    }
    impl SetAutoAttachParams {
        pub const METHOD: &'static str = "Target.setAutoAttach";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetAutoAttachReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AutoAttachRelatedParams {
        #[serde(rename = "targetId")]
        pub target_id: TargetID,
        #[serde(rename = "waitForDebuggerOnStart")]
        pub wait_for_debugger_on_start: bool,
        #[serde(rename = "filter", default, skip_serializing_if = "Option::is_none")]
        pub filter: Option<TargetFilter>,
    }
    impl AutoAttachRelatedParams {
        pub const METHOD: &'static str = "Target.autoAttachRelated";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AutoAttachRelatedReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDiscoverTargetsParams {
        #[serde(rename = "discover")]
        pub discover: bool,
        #[serde(rename = "filter", default, skip_serializing_if = "Option::is_none")]
        pub filter: Option<TargetFilter>,
    }
    impl SetDiscoverTargetsParams {
        pub const METHOD: &'static str = "Target.setDiscoverTargets";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetDiscoverTargetsReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetRemoteLocationsParams {
        #[serde(rename = "locations")]
        pub locations: Vec<RemoteLocation>,
    }
    impl SetRemoteLocationsParams {
        pub const METHOD: &'static str = "Target.setRemoteLocations";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct SetRemoteLocationsReturns {
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetDevToolsTargetParams {
        #[serde(rename = "targetId")]
        pub target_id: TargetID,
    }
    impl GetDevToolsTargetParams {
        pub const METHOD: &'static str = "Target.getDevToolsTarget";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct GetDevToolsTargetReturns {
        #[serde(rename = "targetId", default, skip_serializing_if = "Option::is_none")]
        pub target_id: Option<TargetID>,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct OpenDevToolsParams {
        #[serde(rename = "targetId")]
        pub target_id: TargetID,
        #[serde(rename = "panelId", default, skip_serializing_if = "Option::is_none")]
        pub panel_id: Option<String>,
    }
    impl OpenDevToolsParams {
        pub const METHOD: &'static str = "Target.openDevTools";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct OpenDevToolsReturns {
        #[serde(rename = "targetId")]
        pub target_id: TargetID,
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct AttachedToTargetEvent {
        #[serde(rename = "sessionId")]
        pub session_id: SessionID,
        #[serde(rename = "targetInfo")]
        pub target_info: TargetInfo,
        #[serde(rename = "waitingForDebugger")]
        pub waiting_for_debugger: bool,
    }
    impl AttachedToTargetEvent {
        pub const METHOD: &'static str = "Target.attachedToTarget";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct DetachedFromTargetEvent {
        #[serde(rename = "sessionId")]
        pub session_id: SessionID,
        #[serde(rename = "targetId", default, skip_serializing_if = "Option::is_none")]
        pub target_id: Option<TargetID>,
    }
    impl DetachedFromTargetEvent {
        pub const METHOD: &'static str = "Target.detachedFromTarget";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ReceivedMessageFromTargetEvent {
        #[serde(rename = "sessionId")]
        pub session_id: SessionID,
        #[serde(rename = "message")]
        pub message: String,
        #[serde(rename = "targetId", default, skip_serializing_if = "Option::is_none")]
        pub target_id: Option<TargetID>,
    }
    impl ReceivedMessageFromTargetEvent {
        pub const METHOD: &'static str = "Target.receivedMessageFromTarget";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct TargetCreatedEvent {
        #[serde(rename = "targetInfo")]
        pub target_info: TargetInfo,
    }
    impl TargetCreatedEvent {
        pub const METHOD: &'static str = "Target.targetCreated";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct TargetDestroyedEvent {
        #[serde(rename = "targetId")]
        pub target_id: TargetID,
    }
    impl TargetDestroyedEvent {
        pub const METHOD: &'static str = "Target.targetDestroyed";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct TargetCrashedEvent {
        #[serde(rename = "targetId")]
        pub target_id: TargetID,
        #[serde(rename = "status")]
        pub status: String,
        #[serde(rename = "errorCode")]
        pub error_code: i64,
    }
    impl TargetCrashedEvent {
        pub const METHOD: &'static str = "Target.targetCrashed";
    }
    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct TargetInfoChangedEvent {
        #[serde(rename = "targetInfo")]
        pub target_info: TargetInfo,
    }
    impl TargetInfoChangedEvent {
        pub const METHOD: &'static str = "Target.targetInfoChanged";
    }
}

