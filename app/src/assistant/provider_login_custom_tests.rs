use super::*;

const KEY: &str = "hermes-fixture-key";
const MODEL: &str = "didakt-bot";

fn catalog() -> FixtureResponse {
    json_response(200, json!({"data": [{"id": MODEL}]}))
}

fn hermes_answer() -> FixtureResponse {
    let chunk = |content: &str, finish: Option<&str>| {
        json!({
            "model": MODEL,
            "choices": [{
                "index": 0,
                "delta": {"content": content, "reasoning_content": "hidden"},
                "finish_reason": finish
            }]
        })
    };
    let initial = concat!(
        ": keepalive\r\n\r\n",
        "event: hermes.tool.progress\r\n",
        "data: {\"tool\": \"web_search\"}\r\n\r\n"
    )
    .to_owned()
        + &sse(vec![chunk(
            r#"{"passages":[{"text":"The peak is 500"#,
            None,
        )]);
    let terminal = sse(vec![
        chunk(r#" nanometers.","pages":[1]}],"evidence_limit":""}"#, None),
        chunk("", Some("stop")),
    ]) + "data: [DONE]\r\n\r\n";

    sse_response(initial, terminal)
}

fn open_custom_login(assistant: &mut Assistant) {
    submit(assistant, "/login", None);
    for _ in 0..6 {
        press(assistant, KeyCode::Down, None);
    }
    assert!(render_dialog(assistant).contains("› Custom (OpenAI-compatible)"));
    press(assistant, KeyCode::Enter, None);
    assert!(render_dialog(assistant).contains("Enter the base URL"));
}

#[test]
fn custom_login_saves_endpoint_and_chat_sends_session_header() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provider.json");
    let store = Arc::new(MemoryStore::default());
    let (endpoint, requests) = http_fixture(vec![catalog(), hermes_answer()]);
    let mut assistant = local(&path, &endpoint, &store);

    open_custom_login(&mut assistant);
    assert!(assistant.handle_provider_dialog(Event::Paste(format!("{endpoint}/v1/"))));
    press(&mut assistant, KeyCode::Enter, None);
    assert!(render_dialog(&assistant).contains("Enter an API key"));
    assert!(assistant.handle_provider_dialog(Event::Paste(KEY.into())));
    assert!(!render_dialog(&assistant).contains(KEY));
    press(&mut assistant, KeyCode::Enter, None);
    assert!(render_dialog(&assistant).contains("Enter a model name"));
    assert!(assistant.handle_provider_dialog(Event::Paste(MODEL.into())));
    press(&mut assistant, KeyCode::Enter, None);

    wait_screen(&mut assistant, "Connected to Custom (OpenAI-compatible)");
    let profile = Profile::load(&path).expect("old profile loads");
    assert_eq!(profile.provider, Provider::Custom);
    assert_eq!(profile.model, MODEL);
    // The trailing slash the user typed is normalized away.
    assert_eq!(
        profile.base_url.as_deref(),
        Some(format!("{endpoint}/v1").as_str())
    );
    assert!(!std::fs::read_to_string(&path).unwrap().contains(KEY));
    assert_eq!(
        store
            .get(Provider::Custom)
            .unwrap()
            .unwrap()
            .expose_secret(),
        KEY.as_bytes()
    );

    let login = requests.recv_timeout(DEADLINE).unwrap();
    assert!(
        login.headers.starts_with("get /v1/models "),
        "{}",
        login.headers
    );
    press(&mut assistant, KeyCode::Esc, None);

    ask_about_paper(&mut assistant);
    let chat = requests.recv_timeout(DEADLINE).unwrap();
    assert!(
        chat.headers.starts_with("post /v1/chat/completions "),
        "{}",
        chat.headers
    );
    assert!(
        chat.headers
            .contains(&format!("authorization: bearer {KEY}"))
    );
    assert!(
        chat.headers.contains("x-hermes-session-id: didakt-"),
        "{}",
        chat.headers
    );
    assert_eq!(chat.body["model"], MODEL);
    assert!(chat.body.get("response_format").is_none());
}

#[test]
fn custom_login_rejects_bad_url_and_unreachable_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provider.json");
    let store = Arc::new(MemoryStore::default());
    let (endpoint, _requests) = http_fixture(Vec::new());
    let mut assistant = local(&path, &endpoint, &store);

    open_custom_login(&mut assistant);
    assert!(assistant.handle_provider_dialog(Event::Paste("127.0.0.1:8642/v1".into())));
    press(&mut assistant, KeyCode::Enter, None);
    assert!(render_dialog(&assistant).contains("base URL is invalid"));

    // Port 1 on loopback refuses connections: the gateway is not running.
    assert!(assistant.handle_provider_dialog(Event::Paste("http://127.0.0.1:1/v1".into())));
    press(&mut assistant, KeyCode::Enter, None);
    assert!(assistant.handle_provider_dialog(Event::Paste(KEY.into())));
    press(&mut assistant, KeyCode::Enter, None);
    assert!(assistant.handle_provider_dialog(Event::Paste(MODEL.into())));
    press(&mut assistant, KeyCode::Enter, None);
    wait_screen(&mut assistant, "Could not reach the custom provider");
    assert!(render_dialog(&assistant).contains("Enter a model name"));
}

#[test]
fn profiles_without_base_url_still_load() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provider.json");
    // Written by a version that predates the custom provider.
    std::fs::write(
        &path,
        r#"{"provider":"deep_seek","model":"deepseek-flash","key_source":"saved"}"#,
    )
    .unwrap();
    let profile = Profile::load(&path).expect("old profile loads");
    assert_eq!(profile.provider, Provider::DeepSeek);
    assert_eq!(profile.base_url, None);

    // A custom profile without an endpoint is not valid.
    std::fs::write(
        &path,
        r#"{"provider":"custom","model":"didakt-bot","key_source":"saved"}"#,
    )
    .unwrap();
    assert!(Profile::load(&path).is_err());
}
