use super::*;

fn change(dir: &Path, params: Value) -> Result<(), String> {
    save(dir, serde_json::from_value(params).unwrap())
}

#[test]
fn fresh_profile_becomes_a_native_pi_configuration() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join(".pi/agent");
    assert!(read(&dir).unwrap().providers.is_empty());
    assert!(!dir.exists());
    change(
        &dir,
        json!({"kind":"setKey","provider":"local","key":"!literal-$TEST"}),
    )
    .unwrap();
    change(&dir, json!({"kind":"saveModel","provider":"local","id":"org/model","name":"Small","baseUrl":"http://localhost:9000/v1","api":"openai-completions"})).unwrap();
    change(
        &dir,
        json!({"kind":"defaults","model":"local/org/model","thinking":"low","compaction":false}),
    )
    .unwrap();
    let profile = serde_json::to_value(read(&dir).unwrap()).unwrap();
    assert_eq!(
        profile["providers"]["local"]["models"][0]["id"],
        "org/model"
    );
    assert_eq!(profile["providers"]["local"]["storedKey"], true);
    assert!(!profile.to_string().contains("literal"));
    assert_eq!(
        read_object(&dir, AUTH).unwrap()["local"],
        json!({"type":"api_key","key":"$!literal-$$TEST"})
    );
    assert_eq!(
        read_object(&dir, SETTINGS).unwrap()["defaultModel"],
        "org/model"
    );
    assert_eq!(profile["defaultProvider"], "local");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(dir.join(AUTH)).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    change(
        &dir,
        json!({"kind":"removeModel","provider":"local","id":"org/model"}),
    )
    .unwrap();
    change(&dir, json!({"kind":"removeKey","provider":"local"})).unwrap();
    change(&dir, json!({"kind":"defaults","model":"","thinking":""})).unwrap();
    assert!(read(&dir).unwrap().providers.is_empty());
    assert_eq!(
        json!(read_object(&dir, SETTINGS).unwrap()),
        json!({"compaction":{"enabled":false}})
    );
}

#[test]
fn updates_keep_model_metadata_unrelated_settings_and_credentials() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let login =
        json!({"type":"oauth","access":"private-access","refresh":"private-refresh","expires":123});
    let models = json!({"providers":{"one":{"headers":{"X-Key":"private-header"},"apiKey":"private-inline-key","api":"openai-responses","baseUrl":"https://private-user:private-password@example.com",
        "models":[{"id":"a","name":"Old","reasoning":true,"maxTokens":4096},{"id":"b"}]}}});
    fs::write(
        dir.join(AUTH),
        json!({"two":login,"one":{"type":"api_key","env":{"REGION":"eu"},"key":"private-old"}})
            .to_string(),
    )
    .unwrap();
    fs::write(dir.join(MODELS), models.to_string()).unwrap();
    fs::write(
        dir.join(SETTINGS),
        r#"{"theme":"dark","compaction":{"reserveTokens":7},"defaultProvider":"two"}"#,
    )
    .unwrap();
    let view = serde_json::to_value(read(dir).unwrap()).unwrap();
    assert!(!view.to_string().contains("private-"));
    change(
        dir,
        json!({"kind":"saveModel","provider":"one","id":"a","name":"New"}),
    )
    .unwrap();
    let mut expected = models.clone();
    expected["providers"]["one"]["models"][0]["name"] = json!("New");
    assert_eq!(json!(read_object(dir, MODELS).unwrap()), expected);
    change(
        dir,
        json!({"kind":"setKey","provider":"one","key":"replacement"}),
    )
    .unwrap();
    change(dir, json!({"kind":"removeKey","provider":"two"})).unwrap_err();
    assert_eq!(read_object(dir, AUTH).unwrap()["two"], login);
    change(dir, json!({"kind":"removeKey","provider":"one"})).unwrap();
    assert_eq!(
        read_object(dir, AUTH).unwrap()["one"],
        json!({"type":"api_key","env":{"REGION":"eu"}})
    );
    change(dir, json!({"kind":"defaults","compaction":false})).unwrap();
    assert_eq!(
        json!(read_object(dir, SETTINGS).unwrap()),
        json!({"theme":"dark","compaction":{"enabled":false,"reserveTokens":7},"defaultProvider":"two"})
    );
}

#[test]
fn busy_invalid_and_malformed_files_are_left_intact() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join(AUTH), b"malformed-private-value").unwrap();
    let key = json!({"kind":"setKey","provider":"one","key":"new-private-value"});
    assert!(!change(dir, key.clone()).unwrap_err().contains("private"));
    assert_eq!(
        fs::read(dir.join(AUTH)).unwrap(),
        b"malformed-private-value"
    );
    fs::write(dir.join(AUTH), b"{}").unwrap();
    fs::create_dir(dir.join("auth.json.lock")).unwrap();
    assert!(change(dir, key).unwrap_err().contains("using auth.json"));
    assert_eq!(fs::read(dir.join(AUTH)).unwrap(), b"{}");
    assert!(dir.join("auth.json.lock").is_dir());
    let err = change(dir, json!({"kind":"saveModel","provider":"one","id":"a","name":"","baseUrl":"https://u:private@example.com","api":"openai-completions"})).unwrap_err();
    assert!(!err.contains("private"));
    assert!(!dir.join(MODELS).exists());
    change(
        dir,
        json!({"kind":"defaults","model":"one/model","thinking":"invalid"}),
    )
    .unwrap_err();
    assert!(!dir.join(SETTINGS).exists());
}

#[test]
fn edits_preserve_commented_model_files_and_other_providers() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join(MODELS), br#"{
      // Private endpoints, kept by the owner.
      "providers": {
        "one": {
          "api": "openai-completions",
          "models": [
            { "id": "org/a", "name": "a\"//,]", "baseUrl": "https://one.test/v1", },
            { "id": "b", "baseUrl": "https://two.test/v1", "headers": {"X-Token": "private-key"} } // comma, in comment
            ,
          ],
        },
        "two": {"baseUrl":"https://keep.test",}, // keep this provider
      },
    }"#).unwrap();
    change(dir, json!({"kind":"saveModel","provider":"one","id":"org/a","name":"Edited","api":"openai-responses"})).unwrap();
    change(dir, json!({"kind":"saveModel","provider":"one","id":"c","name":"Third","baseUrl":"https://three.test/v1"})).unwrap();
    let profile = read(dir).unwrap();
    let models = &profile.providers["one"].models;
    assert_eq!(
        models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["org/a", "b", "c"]
    );
    assert_eq!(models[0].name.as_deref(), Some("Edited"));
    assert_eq!(models[0].api.as_deref(), Some("openai-responses"));
    assert!(
        !serde_json::to_string(&profile)
            .unwrap()
            .contains("private-key")
    );
    assert_eq!(
        read_object(dir, MODELS).unwrap()["providers"]["one"]["models"][1]["headers"]["X-Token"],
        "private-key"
    );
    for id in ["c", "org/a", "b"] {
        change(dir, json!({"kind":"removeModel","provider":"one","id":id})).unwrap();
        let contents = fs::read_to_string(dir.join(MODELS)).unwrap();
        assert!(contents.contains("// Private endpoints, kept by the owner."));
        assert!(
            contents.contains(r#""two": {"baseUrl":"https://keep.test",}, // keep this provider"#)
        );
        assert_eq!(
            read_object(dir, MODELS).unwrap()["providers"]["two"]["baseUrl"],
            "https://keep.test"
        );
    }
    let remaining = read_object(dir, MODELS).unwrap();
    assert_eq!(
        remaining["providers"]["one"],
        json!({"api":"openai-completions","headers":{}})
    );
}
