use atom_core::{AgentHandle, Command, Config, Event, Integration, Kind, State};
use atom_core::voice_config::{SatelliteConfig, VoiceConfig};
use jni::{objects::{JClass, JString}, sys::jstring, JNIEnv};
use serde_json::{json, Value};
use std::sync::{Mutex, OnceLock};

struct App {
    agent: AgentHandle,
    integrations: Vec<Integration>,
}

static APP: OnceLock<Mutex<Option<App>>> = OnceLock::new();

#[cfg(target_os = "android")]
struct AndroidSecureStorage {
    vm: jni::JavaVM,
    class: jni::objects::GlobalRef,
}

#[cfg(target_os = "android")]
impl AndroidSecureStorage {
    fn call(&self, method: &str, context: &str, input: &[u8]) -> anyhow::Result<Vec<u8>> {
        use anyhow::Context;
        use jni::objects::{JByteArray, JObject, JValue};

        let mut env = self.vm.attach_current_thread().context("attach Android credential thread")?;
        let context = env.new_string(context).context("create Android credential context")?;
        let input = env.byte_array_from_slice(input).context("create Android credential input")?;
        let context = JObject::from(context);
        let input = JObject::from(input);
        let result = env.call_static_method(
            &self.class,
            method,
            "(Ljava/lang/String;[B)[B",
            &[JValue::Object(&context), JValue::Object(&input)],
        );
        let result = match result {
            Ok(value) => value.l().context("read Android credential result")?,
            Err(error) => {
                if env.exception_check().context("check Android credential exception")? {
                    env.exception_clear().context("clear Android credential exception")?;
                }
                return Err(anyhow::anyhow!("Android Keystore operation failed: {error}"));
            }
        };
        env.convert_byte_array(JByteArray::from(result)).context("read Android credential bytes")
    }
}

#[cfg(target_os = "android")]
impl atom_core::android::SecureStorage for AndroidSecureStorage {
    fn encrypt(&self, context: &str, plaintext: &[u8]) -> anyhow::Result<Vec<u8>> {
        self.call("seal", context, plaintext)
    }

    fn decrypt(&self, context: &str, ciphertext: &[u8]) -> anyhow::Result<Vec<u8>> {
        self.call("unseal", context, ciphertext)
    }
}

#[cfg(target_os = "android")]
fn initialize_secure_storage(env: &JNIEnv<'_>, class: &JClass<'_>) -> Result<(), String> {
    static INITIALIZED: OnceLock<()> = OnceLock::new();
    if INITIALIZED.get().is_none() {
        let vm = env.get_java_vm().map_err(|error| error.to_string())?;
        let class = env.new_global_ref(class).map_err(|error| error.to_string())?;
        atom_core::android::set_secure_storage(Box::new(AndroidSecureStorage { vm, class }));
        INITIALIZED.get_or_init(|| ());
    }
    Ok(())
}

fn app() -> &'static Mutex<Option<App>> {
    APP.get_or_init(|| Mutex::new(None))
}

fn event(event: Event) -> Value {
    match event {
        Event::Delta(text) => json!({"type":"delta", "text":text}),
        Event::Done => json!({"type":"done"}),
        Event::Error(text) => json!({"type":"error", "text":text}),
        Event::Cleared => json!({"type":"cleared"}),
        Event::ToolCall(text) => json!({"type":"tool", "text":text}),
        Event::Approval { id, prompt } => json!({"type":"approval", "id":id, "text":prompt}),
        Event::ApprovalClosed { id } => json!({"type":"approval_closed", "id":id}),
        Event::Integrations(statuses) => json!({"type":"integrations", "statuses":statuses.into_iter().map(|status| {
            let text = match status.state {
                State::Disabled => "Disabled".into(),
                State::Connecting => "Connecting".into(),
                State::Connected { tools } => format!("Connected ({tools} tools)"),
                State::NeedsReconnect => "Needs reconnect".into(),
                State::Failed(error) => format!("Failed: {error}"),
            };
            json!({"id":status.id.to_string(), "status":text})
        }).collect::<Vec<_>>()}),
        Event::IntegrationsRestored { integrations, error } => json!({"type":"restore", "integrations":integrations, "text":error}),
        Event::IntegrationSignInUrl { id, attempt, url } =>
            json!({"type":"signin_url", "id":id.to_string(), "attempt":attempt.to_string(), "url":url}),
        Event::IntegrationSignInCode { id, attempt, code } =>
            json!({"type":"signin_code", "id":id.to_string(), "attempt":attempt.to_string(), "code":code}),
        Event::IntegrationSignInFinished { id, attempt, result } =>
            json!({"type":"signin_finished", "id":id.to_string(), "attempt":attempt.to_string(), "error":result.err()}),
        Event::VoiceStatus { name, status } => json!({"type":"voice_status", "name":name, "status":status}),
        Event::VoiceModelInstallStatus { status, busy } =>
            json!({"type":"voice_model_install_status", "status":status, "busy":busy}),
        Event::VoiceModelsInstalled { vad_model, stt_model, tts_voice } =>
            json!({"type":"voice_models_installed", "vad_model":vad_model, "stt_model":stt_model, "tts_voice":tts_voice}),
        Event::RegistryResults(results) => json!({"type":"registry_results", "results":results}),
        Event::RegistryError(error) => json!({"type":"registry_error", "text":error}),
        Event::LocalServices { id, kind, services } =>
            json!({"type":"local_services", "id":id.to_string(), "kind":kind, "services":services}),
        Event::LocalDiscoveryError { id, kind, error } =>
            json!({"type":"local_discovery_error", "id":id.to_string(), "kind":kind, "text":error}),
        Event::UpdateAvailable(_) | Event::UpdateStatus(_) | Event::Updating | Event::UpdateFailed(_) | Event::Restart => json!({"type":"ignored"}),
    }
}

fn required<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value.get(key).and_then(Value::as_str).ok_or_else(|| format!("Missing {key}"))
}

fn voice_satellites(values: &[Value]) -> Result<Vec<SatelliteConfig>, String> {
    let mut satellites: Vec<SatelliteConfig> = Vec::new();
    for value in values {
        let name = required(value, "name")?.trim();
        let host = required(value, "host")?.trim();
        if name.is_empty() || host.is_empty() {
            return Err("Enter a name and host for every satellite.".into());
        }
        if satellites.iter().any(|satellite| satellite.name.eq_ignore_ascii_case(name)) {
            return Err("Satellite names must be unique.".into());
        }
        let port = required(value, "port")?.trim().parse::<u16>()
            .ok().filter(|port| *port != 0)
            .ok_or("Enter a satellite port between 1 and 65535.")?;
        let key = required(value, "noise_psk")?.trim();
        satellites.push(SatelliteConfig {
            name: name.into(),
            host: host.into(),
            port,
            noise_psk: (!key.is_empty()).then(|| key.to_owned()),
            room: required(value, "room")?.trim().into(),
            ha_device_id: value.get("ha_device_id").and_then(Value::as_str).unwrap_or("").trim().into(),
        });
    }
    Ok(satellites)
}

fn request(value: Value) -> Result<Value, String> {
    let action = required(&value, "action")?;
    let mut slot = app().lock().map_err(|_| "Agent lock failed".to_owned())?;
    #[cfg(target_os = "android")]
    if action == "start" {
        if slot.is_none() {
            let path = std::path::PathBuf::from(required(&value, "path")?);
            atom_core::android::set_data_dir(path).map_err(|_| "Data directory already initialized".to_owned())?;
            let native_path = std::path::PathBuf::from(required(&value, "native_lib_dir")?);
            atom_core::android::set_native_lib_dir(native_path).map_err(|_| "Native library directory already initialized".to_owned())?;
            let config = Config::load().map_err(|e| format!("Could not load settings: {e:#}"))?;
            let integrations = atom_core::integrations::load().map_err(|e| format!("Could not load integrations: {e:#}"))?;
            let agent = atom_core::spawn(config, integrations.clone(), || {});
            *slot = Some(App { agent, integrations });
        }
        return Ok(json!({}));
    }
    let app = slot.as_mut().ok_or("Agent is not started")?;
    match action {
        "settings" => Ok(serde_json::to_value(Config::load().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?),
        "catalog" => serde_json::to_value(
            atom_core::catalog::Catalog::bundled()
                .map_err(|error| format!("Could not load integration catalog: {error:#}"))?.servers,
        ).map_err(|error| error.to_string()),
        "save_settings" => {
            let config: Config = serde_json::from_value(value["config"].clone()).map_err(|e| e.to_string())?;
            if config.base_url.trim().is_empty() || config.model.trim().is_empty() {
                return Err("Base URL and model are required.".into());
            }
            config.save().map_err(|e| format!("Could not save settings: {e:#}"))?;
            app.agent.send(Command::SetConfig(config));
            Ok(json!({}))
        }
        "voice_settings" => {
            let voice = VoiceConfig::load().map_err(|e| format!("Could not load voice settings: {e:#}"))?;
            let satellite = voice.satellites.first().cloned();
            Ok(json!({
                "processing_available": atom_core::voice::processing_available(),
                "host": satellite.as_ref().map(|s| s.host.as_str()).unwrap_or(""),
                "satellites": voice.satellites,
                "port": satellite.as_ref().map(|s| s.port).unwrap_or(6053),
                "room": satellite.as_ref().map(|s| s.room.as_str()).unwrap_or(""),
                "noise_psk": satellite.as_ref().and_then(|s| s.noise_psk.as_deref()).unwrap_or(""),
                "stt_model": voice.stt_model,
                "onnx_runtime": voice.onnx_runtime,
                "vad_model": voice.vad_model,
                "stt_command": voice.stt_command,
                "tts_command": voice.tts_command,
                "tts_voice": voice.tts_voice,
                "ha_url": voice.ha_url,
                "ha_token": voice.ha_token,
                "ha_first": voice.ha_first,
                "ack_phrases": voice.ack_phrases,
                "short_action_ack": voice.short_action_ack,
                "http_bind": voice.http_bind
            }))
        }
        "install_voice_models" => {
            app.agent.send(Command::InstallVoiceModels);
            Ok(json!({}))
        }
        "cancel_voice_model_install" => {
            app.agent.send(Command::CancelVoiceModelInstall);
            Ok(json!({}))
        }
        "save_voice" => {
            let voice_value = value["voice"].as_object().ok_or("Missing voice settings")?;
            let mut voice = VoiceConfig::load().map_err(|e| format!("Could not load voice settings: {e:#}"))?;
            let host = voice_value.get("host").and_then(Value::as_str).unwrap_or("").trim().to_owned();
            if let Some(values) = voice_value.get("satellites") {
                voice.satellites = voice_satellites(values.as_array().ok_or("Invalid satellites list")?)?;
            } else if !host.is_empty() {
                let port_text = voice_value.get("port").and_then(Value::as_str).unwrap_or("").trim();
                let port = if port_text.is_empty() {
                    6053
                } else {
                    port_text.parse::<u16>().ok().filter(|port| *port != 0)
                        .ok_or("Enter a satellite port between 1 and 65535.")?
                };
                let room = voice_value.get("room").and_then(Value::as_str).unwrap_or("").to_owned();
                let psk = voice_value.get("noise_psk").and_then(Value::as_str).unwrap_or("").trim().to_owned();
                let satellite = SatelliteConfig {
                    name: if room.trim().is_empty() { host.clone() } else { room.clone() },
                    host,
                    port,
                    noise_psk: (!psk.is_empty()).then_some(psk),
                    room,
                    ha_device_id: voice.satellites.first().map(|satellite| satellite.ha_device_id.clone()).unwrap_or_default(),
                };
                if let Some(first) = voice.satellites.first_mut() {
                    *first = satellite;
                } else {
                    voice.satellites.push(satellite);
                }
            } else if !voice.satellites.is_empty() {
                voice.satellites.remove(0);
            }
            voice.stt_model = voice_value.get("stt_model").and_then(Value::as_str).unwrap_or("").to_owned();
            if let Some(path) = voice_value.get("onnx_runtime").and_then(Value::as_str) {
                voice.onnx_runtime = path.to_owned();
            }
            if let Some(path) = voice_value.get("vad_model").and_then(Value::as_str) {
                voice.vad_model = path.to_owned();
            }
            if let Some(command) = voice_value.get("stt_command").and_then(Value::as_str) {
                voice.stt_command = command.to_owned();
            }
            if let Some(command) = voice_value.get("tts_command").and_then(Value::as_str) {
                voice.tts_command = command.to_owned();
            }
            voice.tts_voice = voice_value.get("tts_voice").and_then(Value::as_str).unwrap_or("").to_owned();
            voice.ha_url = voice_value.get("ha_url").and_then(Value::as_str).unwrap_or("").to_owned();
            voice.ha_token = voice_value.get("ha_token").and_then(Value::as_str).unwrap_or("").to_owned();
            if let Some(ha_first) = voice_value.get("ha_first").and_then(Value::as_bool) {
                voice.ha_first = ha_first;
            }
            if let Some(phrases) = voice_value.get("ack_phrases") {
                voice.ack_phrases = serde_json::from_value(phrases.clone())
                    .map_err(|_| "Acknowledgement phrases must be a list of text.")?;
            }
            if let Some(enabled) = voice_value.get("short_action_ack").and_then(Value::as_bool) {
                voice.short_action_ack = enabled;
            }
            if let Some(bind) = voice_value.get("http_bind").and_then(Value::as_str) {
                voice.http_bind = bind.trim().to_owned();
            }
            voice.save().map_err(|e| format!("Could not save voice settings: {e:#}"))?;
            app.agent.send(Command::ReloadVoice);
            Ok(json!({}))
        }
        "list" => Ok(json!(app.integrations)),
        "save_integration" => {
            let integration: Integration = serde_json::from_value(value["integration"].clone()).map_err(|e| e.to_string())?;
            integration.validate()?;
            if !matches!(integration.kind, Kind::HomeAssistant { .. } | Kind::McpHttp { .. } | Kind::McpOAuth { .. }) {
                return Err("This integration is not available on Android.".into());
            }
            app.integrations.retain(|i| i.id != integration.id);
            app.integrations.push(integration);
            app.agent.send(Command::SetIntegrations(app.integrations.clone()));
            Ok(json!({}))
        }
        "delete_integration" => {
            let id = uuid::Uuid::parse_str(required(&value, "id")?).map_err(|e| e.to_string())?;
            app.integrations.retain(|i| i.id != id);
            app.agent.send(Command::SetIntegrations(app.integrations.clone()));
            Ok(json!({}))
        }
        "set_api_key" => {
            let id = uuid::Uuid::parse_str(required(&value, "id")?).map_err(|e| e.to_string())?;
            let key = required(&value, "key")?;
            let integration = app.integrations.iter_mut().find(|i| i.id == id)
                .ok_or("Integration no longer exists.")?;
            integration.set_api_key(key)?;
            app.agent.send(Command::SetIntegrations(app.integrations.clone()));
            Ok(json!({}))
        }
        "send" => { app.agent.send(Command::Send(required(&value, "text")?.to_owned())); Ok(json!({})) }
        "cancel" => { app.agent.send(Command::Cancel); Ok(json!({})) }
        "clear" => { app.agent.send(Command::Clear); Ok(json!({})) }
        "approve" => {
            let id = uuid::Uuid::parse_str(required(&value, "id")?).map_err(|e| e.to_string())?;
            let allowed = value["allowed"].as_bool().ok_or("Missing approval")?;
            app.agent.send(Command::Approve { id, allowed });
            Ok(json!({}))
        }
        "search_registry" => {
            app.agent.send(Command::SearchRegistry(required(&value, "query")?.to_owned()));
            Ok(json!({}))
        }
        "discover_local" => {
            let id = uuid::Uuid::parse_str(required(&value, "id")?).map_err(|e| e.to_string())?;
            let kind = serde_json::from_value(value["kind"].clone()).map_err(|e| e.to_string())?;
            app.agent.send(Command::DiscoverLocalServices { id, kind });
            Ok(json!({}))
        }
        "cancel_local_discovery" => {
            let id = uuid::Uuid::parse_str(required(&value, "id")?).map_err(|e| e.to_string())?;
            app.agent.send(Command::CancelLocalDiscovery { id });
            Ok(json!({}))
        }
        "signin" => {
            let id = uuid::Uuid::parse_str(required(&value, "id")?).map_err(|e| e.to_string())?;
            let attempt = uuid::Uuid::new_v4();
            app.agent.send(Command::SignInIntegration { id, attempt });
            Ok(json!({"attempt":attempt.to_string()}))
        }
        "cancel_signin" => {
            let id = uuid::Uuid::parse_str(required(&value, "id")?).map_err(|e| e.to_string())?;
            let attempt = uuid::Uuid::parse_str(required(&value, "attempt")?).map_err(|e| e.to_string())?;
            app.agent.send(Command::CancelIntegrationSignIn { id, attempt });
            Ok(json!({}))
        }
        "poll" => {
            let mut events = Vec::new();
            while let Some(next) = app.agent.try_recv() {
                if let Event::IntegrationsRestored { integrations, .. } = &next {
                    app.integrations = integrations.clone();
                }
                events.push(event(next));
            }
            Ok(json!(events))
        }
        _ => Err("Unknown request".into()),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_thehayzes_zoram_NativeBridge_request(
    mut env: JNIEnv, class: JClass, input: JString,
) -> jstring {
    #[cfg(target_os = "android")]
    let initialization = initialize_secure_storage(&env, &class);
    #[cfg(not(target_os = "android"))]
    let initialization = { let _ = class; Ok::<_, String>(()) };
    let result = initialization.and_then(|_| env.get_string(&input).map_err(|e| e.to_string()))
        .and_then(|s| serde_json::from_str::<Value>(&s.to_string_lossy()).map_err(|e| e.to_string()))
        .and_then(request)
        .unwrap_or_else(|error| json!({"error":error}));
    match env.new_string(result.to_string()) {
        Ok(text) => text.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atom_core::IntegrationStatus;

    #[test]
    fn reports_integration_status_and_errors_to_the_ui() {
        let id = uuid::Uuid::new_v4();
        let value = event(Event::Integrations(vec![IntegrationStatus {
            id, state: State::Failed("connection failed".into()),
        }]));
        assert_eq!(value["statuses"][0]["id"], id.to_string());
        assert_eq!(value["statuses"][0]["status"], "Failed: connection failed");
        assert_eq!(event(Event::Error("failure".into()))["text"], "failure");
    }

    #[test]
    fn missing_required_request_fields_are_errors() {
        assert!(request(json!({})).unwrap_err().contains("action"));
        assert!(required(&json!({"text": 1}), "text").is_err());
    }

    #[test]
    fn approval_event_includes_its_request_id() {
        let id = uuid::Uuid::new_v4();
        let value = event(Event::Approval { id, prompt: "Allow?".into() });
        assert_eq!(value["id"], id.to_string());
        assert_eq!(value["text"], "Allow?");
    }

    #[test]
    fn sign_in_completion_includes_its_attempt_identity() {
        let id = uuid::Uuid::new_v4();
        let attempt = uuid::Uuid::new_v4();
        let value = event(Event::IntegrationSignInFinished { id, attempt, result: Ok(()) });
        assert_eq!(value["id"], id.to_string());
        assert_eq!(value["attempt"], attempt.to_string());
        assert!(value["error"].is_null());
    }

    #[test]
    fn discovery_results_identify_the_request_and_service() {
        let id = uuid::Uuid::new_v4();
        let value = event(Event::LocalServices {
            id,
            kind: atom_core::discovery::DiscoveryKind::EspHome,
            services: vec![atom_core::discovery::LocalService {
                name: "Kitchen".into(), host: "192.0.2.1".into(), port: 6053, url: None,
            }],
        });
        assert_eq!(value["id"], id.to_string());
        assert_eq!(value["kind"], "esp_home");
        assert_eq!(value["services"][0]["port"], 6053);
    }

    #[test]
    fn reports_registry_results_and_errors_separately_from_chat() {
        let results = event(Event::RegistryResults(vec![(
            "Example".into(), Some("Example server".into()), vec!["https://example.com/mcp".into()],
        )]));
        assert_eq!(results["type"], "registry_results");
        assert_eq!(results["results"][0][2][0], "https://example.com/mcp");
        let error = event(Event::RegistryError("Registry unavailable".into()));
        assert_eq!(error["type"], "registry_error");
        assert_eq!(error["text"], "Registry unavailable");
    }

    #[test]
    fn validates_all_voice_satellites() {
        let input = json!([
            {"name":"Kitchen","host":"kitchen.local","port":"6053","room":"Kitchen","ha_device_id":"abc123","noise_psk":""},
            {"name":"Study","host":"study.local","port":"6054","room":"Study","noise_psk":"key"}
        ]);
        let satellites = voice_satellites(input.as_array().unwrap()).unwrap();
        assert_eq!(satellites.len(), 2);
        assert_eq!(satellites[0].ha_device_id, "abc123");
        assert!(satellites[1].ha_device_id.is_empty());
        assert_eq!(satellites[1].port, 6054);
        assert_eq!(satellites[1].noise_psk.as_deref(), Some("key"));
        let duplicate = json!([
            {"name":"Kitchen","host":"one","port":"6053","room":"","noise_psk":""},
            {"name":"kitchen","host":"two","port":"6053","room":"","noise_psk":""}
        ]);
        assert!(voice_satellites(duplicate.as_array().unwrap()).is_err());
        let invalid = json!([{"name":"Study","host":"host","port":"0","room":"","noise_psk":""}]);
        assert!(voice_satellites(invalid.as_array().unwrap()).is_err());
    }
}
