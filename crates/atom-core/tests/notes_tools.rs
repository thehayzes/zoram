use atom_core::tools;

#[tokio::test]
async fn model_can_save_preferences_and_memory() {
    let dir = std::env::temp_dir().join(format!("atom-e2e-{}", std::process::id()));
    std::env::set_var("XDG_DATA_HOME", &dir);
    let (tools, _) = tools::connect(&[]).await;

    let out = tools.call("atom__preferences_add", r#"{"entry":"Call me Sam"}"#).await;
    assert_eq!(out.text, "Saved to user preferences.");
    tools.call("atom__memory_add", r#"{"entry":"Wifi is in the garage"}"#).await;
    let out = tools.call("atom__memory_add", r#"{}"#).await;
    assert!(out.text.starts_with("Error"), "{}", out.text);

    assert_eq!(std::fs::read_to_string(dir.join("atom/preferences.md")).unwrap(), "- Call me Sam\n");
    assert_eq!(std::fs::read_to_string(dir.join("atom/memory.md")).unwrap(), "- Wifi is in the garage\n");
    let _ = std::fs::remove_dir_all(&dir);
}
