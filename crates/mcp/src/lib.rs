//! MCP-сервер `untra` по stdio: инструмент `fetch` (режим «запрос», без JS-движка).
#![forbid(unsafe_code)]

mod aria;
mod capture;
mod convert;
mod handoff;
mod report;
mod server;
mod session;
mod snapref;
mod storage_state;
mod upload;

use std::path::PathBuf;

use rmcp::ServiceExt;
use untra_net::{Client, ResolveOverride};
use untra_profile::types::Profile;

pub use server::{
    CLICK_DESCRIPTION, CONSOLE_DESCRIPTION, COOKIES_DESCRIPTION, DEFAULT_MAX_CHARS, DEFAULT_WAIT_MS, DESCRIPTION_MAX_CHARS, EVALUATE_DESCRIPTION, FILL_DESCRIPTION,
    HISTORY_DESCRIPTION, HOVER_DESCRIPTION, MAX_CHARS_LIMIT, MAX_WAIT_MS, NAVIGATE_DESCRIPTION, NETWORK_DESCRIPTION, PRESS_KEY_DESCRIPTION, SCREENSHOT_DESCRIPTION,
    SCROLL_DESCRIPTION, SNAPSHOT_DESCRIPTION, TABS_DESCRIPTION, TOOL_DESCRIPTION, TYPE_DESCRIPTION, UPLOAD_DESCRIPTION, Untra, WAIT_FOR_DESCRIPTION, WAIT_FOR_HUMAN_DESCRIPTION,
    obstacle_json, obstacle_line, unloaded_json, unloaded_line,
};
pub use capture::{
    Body, Book, CapturePage, ConsoleItem, Frame, Initiator, NO_CAPTURE, NetRequest, Reply, RequestScope, RequestState, Requests, SocketFrame, SpillDir,
};
pub use convert::{DumpFormat, dump};
pub use upload::UploadDir;
pub use handoff::{DOCUMENT_OBSTACLE, Handoff, HandoffLink, PageLink};
pub use session::{
    Clicked, ConsoleEntry, ConsoleLog, Dialog, ElementState, Evaluated, InputMode, LocalStorage, Navigated, NetRecord, NewTab, PAGE_KEPT, PageBackend, PageFactory, REF_ATTR, next_job,
    Scrolled, Shot, ShotFormat, ShotOptions, SnapNode, SnapshotTree, TabInfo, TabJob, TabRequest, busy_text, silent_text, stuck_text,
};

/// Предел тела ответа после распаковки (64 МиБ, как у `untra run`): защита от бомбы распаковки
/// у `fetch`, документов и подресурсов страницы.
pub const MAX_BODY_BYTES: u64 = 64 << 20;

/// Параметры сессии сервера (те же, что у `untra fetch`).
pub struct Config {
    pub profile: Profile,
    pub ca_pem: Option<Vec<u8>>,
    pub resolve: Vec<ResolveOverride>,
    pub allow_private: bool,
    pub proxy: Option<String>,
    pub session: Option<PathBuf>,
}

/// Собирает клиент сессии.
pub fn build_client(c: Config) -> Result<Client, String> {
    let mut b = Client::builder(c.profile)
        .allow_private(c.allow_private)
        .connect_timeout(server::CONNECT_TIMEOUT)
        .timeout(server::STEP_TIMEOUT)
        .max_body_bytes(MAX_BODY_BYTES);
    if let Some(p) = c.ca_pem {
        b = b.ca_pem(p);
    }
    for r in c.resolve {
        b = b.resolve(r);
    }
    if let Some(p) = c.proxy {
        b = b.proxy(p);
    }
    if let Some(d) = c.session {
        b = b.session_dir(d);
    }
    b.build().map_err(|e| e.to_string())
}

/// Обслуживает `handler` по stdin/stdout до закрытия ввода; полный режим —
/// [`Untra::with_pages`].
pub fn serve_stdio(handler: Untra) -> Result<(), String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let served = rt.block_on(async {
        let running = handler
            .serve(rmcp::transport::stdio())
            .await
            .map_err(|e| format!("MCP: {e}"))?;
        running.waiting().await.map_err(|e| format!("MCP: {e}"))?;
        Ok(())
    });
    // Ввод закрыт, ответы дописаны: незаконченный вызов страницы (`spawn_blocking`) ждать некому,
    // а обычный `drop` ждал бы его до конца срока.
    rt.shutdown_background();
    served
}
