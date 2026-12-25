//! The session with the values its secret references were delivered (#1126) taken out of everything it fails
//! with, logs and reports.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{OrreryError, Result, Subscription};
use orrery_contracts::agents::{
    AgentSession, ConfigOptionValue, FileCheckpoints, FileEditListener, FileRewindApplied, FileRewindPreview,
    LiveControlScope, LiveSessionControl, LiveSessionControlKind, LiveSessionControlOutcome, LiveSessionControls,
    LiveSessionDiagnostics, LiveSettingRestored, LiveSettingsCheckpoint, PromptInput, PromptOptions,
    SessionConfigOption, SessionLayer, TurnResult,
};
use orrery_guards::secrets::{redact_error, redacting_logger};
use orrery_js::json::{from_value, to_value};
use orrery_model::secrets::SecretRedactor;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::{ClaudeSdkSessionOptions, open_continuing};

struct Secrets {
    values: Vec<String>,
    redactor: SecretRedactor,
}

impl Secrets {
    fn error(&self, error: OrreryError) -> OrreryError {
        redact_error(error, &self.values)
    }

    /// `redactSecretValues(value, values)`: every text in it. A secret can equal one of the fixed words a
    /// report is made of, such as a permission mode. That word is Orrery's own and a report without it has no
    /// meaning, so it stays.
    fn shape<T: Serialize + DeserializeOwned>(&self, value: &T) -> Result<T> {
        let mut shape = to_value(value);
        let mut texts = Vec::new();
        find_texts(&shape, String::new(), &mut texts);
        for at in texts {
            let Some(Value::String(text)) = shape.pointer_mut(&at) else {
                continue;
            };
            let redacted = self.redactor.text(text);
            if redacted == *text {
                continue;
            }
            let said = std::mem::replace(text, redacted);
            if from_value::<T>(shape.clone()).is_err()
                && let Some(text) = shape.pointer_mut(&at)
            {
                *text = Value::String(said);
            }
        }
        from_value(shape).map_err(OrreryError::foreign)
    }

    fn text(&self, text: Option<String>) -> Option<String> {
        text.map(|text| self.redactor.text(&text))
    }
}

/// The JSON pointer of every text in `value`. The keys of a report are field names, with nothing to escape.
fn find_texts(value: &Value, at: String, texts: &mut Vec<String>) {
    match value {
        Value::String(_) => texts.push(at),
        Value::Array(items) => {
            for (n, item) in items.iter().enumerate() {
                find_texts(item, format!("{at}/{n}"), texts);
            }
        }
        Value::Object(fields) => {
            for (name, field) in fields {
                find_texts(field, format!("{at}/{name}"), texts);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

pub(super) async fn open(options: ClaudeSdkSessionOptions) -> Result<Rc<dyn AgentSession>> {
    let secrets = options.secret_values.iter().filter(|value| !value.is_empty());
    let values: Vec<String> = secrets.cloned().collect();
    if values.is_empty() {
        return open_continuing(options).await;
    }
    let logged = values.clone();
    let options = ClaudeSdkSessionOptions {
        logger: redacting_logger(options.logger.clone(), Rc::new(move || logged.clone())),
        ..options
    };
    let secrets = Rc::new(Secrets {
        redactor: SecretRedactor::new(&values),
        values,
    });
    let session = open_continuing(options).await.map_err(|error| secrets.error(error))?;
    Ok(Rc::new(RedactedSession { session, secrets }))
}

struct RedactedSession {
    session: Rc<dyn AgentSession>,
    secrets: Rc<Secrets>,
}

#[async_trait(?Send)]
impl SessionLayer for RedactedSession {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.session
    }

    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        let done = self.session.prompt(input, options).await;
        done.map_err(|error| self.secrets.error(error))
    }

    async fn set_config_option(&self, config_id: &str, value: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        let set = self.session.set_config_option(config_id, value).await;
        set.map_err(|error| self.secrets.error(error))
    }

    async fn cancel(&self) -> Result<()> {
        self.session.cancel().await.map_err(|error| self.secrets.error(error))
    }

    async fn close(&self) -> Result<()> {
        self.session.close().await.map_err(|error| self.secrets.error(error))
    }

    /// What the live controls report and refuse has the values taken out too (#1144).
    fn live_controls(&self) -> Option<Rc<dyn LiveSessionControls>> {
        self.session.live_controls().map(|controls| {
            Rc::new(RedactedControls {
                controls,
                secrets: self.secrets.clone(),
            }) as Rc<dyn LiveSessionControls>
        })
    }

    /// A path Claude Code reports can hold a secret value too.
    fn file_checkpoints(&self) -> Option<Rc<dyn FileCheckpoints>> {
        self.session.file_checkpoints().map(|checkpoints| {
            Rc::new(RedactedCheckpoints {
                checkpoints,
                secrets: self.secrets.clone(),
            }) as Rc<dyn FileCheckpoints>
        })
    }
}

struct RedactedControls {
    controls: Rc<dyn LiveSessionControls>,
    secrets: Rc<Secrets>,
}

#[async_trait(?Send)]
impl LiveSessionControls for RedactedControls {
    fn kinds(&self) -> &[LiveSessionControlKind] {
        self.controls.kinds()
    }

    async fn diagnostics(&self) -> Result<LiveSessionDiagnostics> {
        match self.controls.diagnostics().await {
            Ok(diagnostics) => self.secrets.shape(&diagnostics),
            Err(error) => Err(self.secrets.error(error)),
        }
    }

    async fn apply(
        &self,
        control: LiveSessionControl,
        scope: Option<LiveControlScope>,
    ) -> Result<LiveSessionControlOutcome> {
        match self.controls.apply(control, scope).await {
            Ok(outcome) => self.secrets.shape(&outcome),
            Err(error) => Err(self.secrets.error(error)),
        }
    }

    fn checkpoint(&self) -> Option<Rc<dyn LiveSettingsCheckpoint>> {
        self.controls.checkpoint().map(|taken| {
            Rc::new(RedactedCheckpoint {
                taken,
                secrets: self.secrets.clone(),
            }) as Rc<dyn LiveSettingsCheckpoint>
        })
    }
}

struct RedactedCheckpoint {
    taken: Rc<dyn LiveSettingsCheckpoint>,
    secrets: Rc<Secrets>,
}

#[async_trait(?Send)]
impl LiveSettingsCheckpoint for RedactedCheckpoint {
    async fn restore(&self) -> Result<Vec<LiveSettingRestored>> {
        self.secrets.shape(&self.taken.restore().await?)
    }
}

struct RedactedCheckpoints {
    checkpoints: Rc<dyn FileCheckpoints>,
    secrets: Rc<Secrets>,
}

#[async_trait(?Send)]
impl FileCheckpoints for RedactedCheckpoints {
    fn session_id(&self) -> &str {
        self.checkpoints.session_id()
    }

    fn observe(&self, listener: FileEditListener) -> Subscription {
        self.checkpoints.observe(listener)
    }

    async fn preview(&self, checkpoint: &str) -> Result<FileRewindPreview> {
        let preview = self.checkpoints.preview(checkpoint).await;
        let preview = preview.map_err(|error| self.secrets.error(error))?;
        let clean = |file: &String| self.secrets.redactor.text(file);
        Ok(FileRewindPreview {
            files: preview.files.iter().map(clean).collect(),
            error: self.secrets.text(preview.error),
            ..preview
        })
    }

    async fn rewind(&self, checkpoint: &str) -> Result<FileRewindApplied> {
        let applied = self.checkpoints.rewind(checkpoint).await;
        let applied = applied.map_err(|error| self.secrets.error(error))?;
        Ok(FileRewindApplied {
            error: self.secrets.text(applied.error),
            ..applied
        })
    }
}
