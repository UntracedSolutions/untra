//! Выбор файлов под CDP: `Page.setInterceptFileChooserDialog`, `Page.fileChooserOpened`, `DOM.setFileInputFiles`
//! (Blink `InspectorPageAgent::FileChooserOpened`, `inspector_page_agent.cc:1938`, `InspectorDOMAgent::setFileInputFiles`,
//! `inspector_dom_agent.cc:1797`). Агент `Page` у Chrome свой на сессию; окно не открывается и отменяется, если этого
//! просит хоть одна. Событие приходит всем сессиям цели (адресной доставки у шины нет).

use super::*;
use std::collections::HashMap;
use untra_page::FileChooserMode;

/// Поля агента `Page` сессии; `Page.disable` сбрасывает все (`ClearAllFields`).
#[derive(Clone, Copy, Default)]
struct Agent {
    enabled: bool,
    suppress: bool,
    cancel: bool,
    /// `Page.enable{enableFileChooserOpenedEvent}`.
    report: bool,
}

/// Меняет агента сессии и передаёт странице новый режим цели.
type SetAgent<'a> = &'a dyn Fn(&dyn Fn(&mut Agent)) -> Result<(), CdpError>;

/// Агенты по целям и сессиям.
#[derive(Default)]
pub(super) struct Files(Mutex<HashMap<String, HashMap<String, Agent>>>);

impl Files {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, HashMap<String, Agent>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Включён ли агент страницы у сессии (`Page.enable`).
    pub(super) fn page_enabled(&self, target: &str, session: &str) -> bool {
        self.lock().get(target).and_then(|s| s.get(session)).is_some_and(|a| a.enabled)
    }

    /// Режим страницы цели: сумма включённых агентов.
    fn mode(&self, target: &str) -> FileChooserMode {
        mode_of(self.lock().get(target).into_iter().flat_map(HashMap::values))
    }

    /// Меняет агента сессии. Новый режим цели сначала принимает страница (`apply`); отказ — агент прежний, и
    /// повтор команды дойдёт до страницы снова.
    fn change(
        &self,
        target: &str,
        session: &str,
        f: &dyn Fn(&mut Agent),
        apply: impl FnOnce(FileChooserMode) -> Result<(), CdpError>,
    ) -> Result<(), CdpError> {
        let mut agents = self.lock().get(target).cloned().unwrap_or_default();
        let before = mode_of(agents.values());
        let agent = agents.entry(session.to_string()).or_default();
        f(agent);
        let agent = *agent;
        let mode = mode_of(agents.values());
        if mode != before {
            apply(mode)?;
        }
        self.lock().entry(target.to_string()).or_default().insert(session.to_string(), agent);
        Ok(())
    }
}

fn mode_of<'a>(agents: impl Iterator<Item = &'a Agent>) -> FileChooserMode {
    let mut m = FileChooserMode::default();
    for a in agents.filter(|a| a.enabled) {
        m.suppress |= a.suppress;
        m.cancel |= a.cancel;
        m.report |= a.suppress || a.report;
    }
    m
}

fn flag(p: &Value, k: &str) -> Result<Option<bool>, CdpError> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(de_error(k, "boolean value expected")),
    }
}

impl CdpBackend {
    /// `Page.setInterceptFileChooserDialog` и след `Page.enable`/`disable` в агенте сессии; `None` — команда идёт дальше.
    pub(super) fn file_chooser_agent(&self, session: &str, target: &str, method: &str, p: &Value) -> Option<Result<PageReply, CdpError>> {
        let set = |f: &dyn Fn(&mut Agent)| {
            self.files.change(target, session, f, |mode| self.call(target, EVAL_WAIT, op::SetFileChooserMode { mode }))
        };
        match method {
            "Page.enable" => match flag(p, "enableFileChooserOpenedEvent") {
                Ok(v) => set(&|a| (a.enabled, a.report) = (true, v.unwrap_or(false))).err().map(Err),
                Err(e) => Some(Err(e)),
            },
            "Page.disable" => set(&|a| *a = Agent::default()).err().map(Err),
            _ => Some(self.intercept_file_chooser(p, &set)),
        }
    }

    fn intercept_file_chooser(&self, p: &Value, set: SetAgent) -> Result<PageReply, CdpError> {
        let on = flag(p, "enabled")?.ok_or_else(|| de_error("enabled", "mandatory field missing"))?;
        let cancel = flag(p, "cancel")?.unwrap_or(false);
        set(&|a| (a.suppress, a.cancel) = (on, on && cancel))?;
        Ok(PageReply { result: json!({}), ..Default::default() })
    }

    /// Сессия закрыта: её агента больше нет.
    pub(super) fn files_session_closed(&self, session: &str, target: &str) {
        let before = self.files.mode(target);
        let mut all = self.files.lock();
        if let Some(t) = all.get_mut(target) {
            t.remove(session);
            if t.is_empty() {
                all.remove(target);
            }
        }
        drop(all);
        let mode = self.files.mode(target);
        if mode != before {
            self.post(target, op::SetFileChooserMode { mode });
        }
    }

    /// `Page.fileChooserOpened` окон, открытых страницей.
    pub(super) fn file_chooser_events(&self, target: &str, opened: &[op::FileChooser]) -> Vec<(String, Value)> {
        if opened.is_empty() || !self.files.mode(target).report {
            return Vec::new();
        }
        let event = |o: &op::FileChooser| {
            let mode = if o.multiple { "selectMultiple" } else { "selectSingle" };
            ("Page.fileChooserOpened".to_string(), json!({"frameId": Self::frame_name(target, o.frame), "mode": mode, "backendNodeId": o.backend}))
        };
        opened.iter().map(event).collect()
    }

    /// `DOM.setFileInputFiles`.
    pub(super) fn set_file_input_files(&self, session: &str, target: &str, p: &Value) -> Result<PageReply, CdpError> {
        let list = match p.get("files") {
            Some(Value::Array(a)) => a,
            Some(_) => return Err(de_error("files", "array expected")),
            None => return Err(de_error("files", "mandatory field missing")),
        };
        let files = list.iter().map(|f| f.as_str().map(String::from)).collect::<Option<Vec<_>>>().ok_or_else(|| de_error("files", "string value expected"))?;
        let backend = self.dom_assert_node(session, target, self.loaders(target)?, p)?;
        self.call(target, EVAL_WAIT, op::SetFileInputFiles { backend, files })?.map_err(CdpError::server)?;
        self.after_script(target);
        Ok(PageReply { result: json!({}), ..Default::default() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Страница отказала — режим не запомнен: повтор команды доходит до страницы снова.
    #[test]
    fn refused_mode_is_not_remembered() {
        let files = Files::default();
        let calls = std::cell::RefCell::new(Vec::new());
        let set = |ok: bool| {
            files.change("T", "S", &|a| (a.enabled, a.suppress) = (true, true), |m| {
                calls.borrow_mut().push(m.suppress);
                if ok { Ok(()) } else { Err(CdpError::server("target closed")) }
            })
        };
        assert!(set(false).is_err());
        assert!(!files.mode("T").suppress);
        assert!(set(true).is_ok());
        assert!(files.mode("T").suppress);
        assert!(set(true).is_ok());
        assert_eq!(*calls.borrow(), [true, true]);
    }
}
