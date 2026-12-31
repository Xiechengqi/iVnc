use super::*;
use crate::agent::{store::assistants::Assistant, task::TaskAssistant};
use serde_json::json;

fn may_continue(view: &TaskView, assistant: &Assistant) -> bool {
    assistant.enabled
        && view
            .start_app
            .as_ref()
            .is_some_and(|id| assistant.apps.contains(id))
        && match &view.target {
            Target::None => true,
            Target::Desktop => false,
            Target::App { id, .. } => assistant.apps.contains(id),
        }
}

impl AgentService {
    pub(in crate::agent) fn assistants(&self) -> Result<Value, ApiError> {
        let store = &self.inner.store;
        Ok(json!({
            "assistants": store.assistants()?,
            "apps": self.inner.targets.app_choices(true)?,
            "calls": store.calls()?,
        }))
    }

    pub(in crate::agent) fn edit_assistant(
        &self,
        id: Option<&str>,
        body: Option<Value>,
    ) -> Result<Value, ApiError> {
        let _change = self.inner.history_change.lock().unwrap();
        let apps = if body.is_some() {
            self.inner
                .targets
                .entries(&Target::None)?
                .0
                .into_iter()
                .map(|(app, ..)| app.id)
                .collect()
        } else {
            Vec::new()
        };
        let (assistant, key) = self
            .inner
            .store
            .edit_assistant(id, body, &apps, timestamp())?;
        if let Some(id) = id {
            self.update_access(id, key.is_none().then_some(&assistant))?;
        }
        let mut response = json!({"assistant": assistant});
        if let Some(key) = key {
            response["key"] = key.into();
        }
        Ok(response)
    }

    pub(in crate::agent) fn delete_assistant(&self, id: &str) -> Result<(), ApiError> {
        let _change = self.inner.history_change.lock().unwrap();
        self.inner.store.delete_assistant(id)?;
        self.update_access(id, None)
    }

    fn update_access(&self, id: &str, assistant: Option<&Assistant>) -> Result<(), ApiError> {
        let mut state = self.inner.state.lock().unwrap();
        let Ok(task) = state.live_task() else {
            return Ok(());
        };
        if !task.read(|v| v.assistant.as_ref().is_some_and(|a| a.id == id)) {
            return Ok(());
        }
        let keep = assistant.filter(|a| task.read(|v| may_continue(v, a)));
        let allowed = state
            .allowed
            .get_or_insert_with(|| watch::channel(HashSet::new()).0);
        allowed.send_replace(
            keep.into_iter()
                .flat_map(|a| a.apps.iter().cloned())
                .collect(),
        );
        if keep.is_none() {
            self.stop_locked(&mut state, timestamp())?;
        }
        Ok(())
    }

    pub(super) fn restore_assistant(&self) {
        let Some(source) = self
            .inner
            .state
            .lock()
            .unwrap()
            .task
            .as_ref()
            .and_then(|t| t.read(|v| v.assistant.clone()))
        else {
            return;
        };
        let assistant = self
            .inner
            .store
            .assistants()
            .unwrap_or_default()
            .into_iter()
            .find(|a| a.id == source.id);
        let _ = self.update_access(&source.id, assistant.as_ref());
    }

    // The caller holds history_change across the request-id lookup and launch.
    pub(super) fn assistant_start(
        &self,
        assistant: &Assistant,
        text: &str,
        app: &str,
        request_id: Option<&str>,
    ) -> Result<TaskView, ApiError> {
        validate_text(text)?;
        if let Some(request_id) = request_id {
            if request_id.chars().count() > 100 {
                return Err(ApiError::new(
                    "text_invalid",
                    "Use at most 100 characters for request_id",
                ));
            }
            if let Some(view) = self.history(None)?.into_iter().find(|v| {
                v.assistant.as_ref().is_some_and(|a| {
                    a.id == assistant.id && a.request_id.as_deref() == Some(request_id)
                })
            }) {
                return Ok(view);
            }
        }
        let targets = self.inner.targets.restricted(&assistant.apps);
        let id = assistant
            .apps
            .iter()
            .find(|id| id.eq_ignore_ascii_case(app));
        let (selected, _) = targets
            .resolve(id.map_or(app, String::as_str))
            .map_err(|e| {
                if id.is_some()
                    || (!assistant.apps.is_empty()
                        && !matches!(e.code, "target_unknown" | "app_not_allowed"))
                {
                    ApiError::new("app_unavailable", "Application unavailable")
                } else {
                    ApiError::new("app_not_allowed", "Choose an app from list_apps")
                }
            })?;
        if self.inner.state.lock().unwrap().live_task().is_ok() {
            return Err(ApiError::new(
                "busy",
                "Another task is running. Try again later.",
            ));
        }
        let target = Target::App {
            id: selected.id,
            name: selected.name,
        };
        let (mut machine, engine) = self.new_task(target).map_err(|e| match e.code {
            "agent_not_configured" | "agent_engine_invalid" => {
                ApiError::new("not_ready", "Configure the model in iVnc first")
            }
            _ => e,
        })?;
        machine.assistant = Some(TaskAssistant {
            id: assistant.id.clone(),
            name: assistant.name.clone(),
            request_id: request_id.map(str::to_owned),
        });
        machine.launch_app = true;
        let mut state = self.inner.state.lock().unwrap();
        state.allowed = targets.allowed;
        let view = self.launch(
            &mut state,
            machine,
            Input::Start { text: text.into() },
            engine,
        );
        self.inner.store.schedule_changes.send_replace(());
        Ok(view)
    }
}
