//! The redaction corpus. Every row is an input and exactly what must be
//! stored. Rows in `KEEP` must come back unchanged: they are useful trace text
//! that an over-eager scanner would destroy.

use std::time::Instant;

use serde_json::json;
use tasklings_core::redact::{STRING_LIMIT, clean, redact};
use tasklings_core::trace::{clean_event, line};

const REDACT: &[(&str, &str)] = &[
    // Shell and env assignments: the whole value, whatever it looks like.
    ("DB_PASSWORD=hunter", "DB_PASSWORD=[redacted:assignment]"),
    ("TOKEN=abc", "TOKEN=[redacted:assignment]"),
    (
        "PASSWORD=correcthorsebattery",
        "PASSWORD=[redacted:assignment]",
    ),
    (
        "export TOKEN=abcdefgh",
        "export TOKEN=[redacted:assignment]",
    ),
    (
        "SECRET=p@ss!w0rdLong#tail end",
        "SECRET=[redacted:assignment] end",
    ),
    ("PASSWORD=hunter2!extra99", "PASSWORD=[redacted:assignment]"),
    ("password=Tr0ub4dor&3xyz", "password=[redacted:assignment]"),
    (
        "mysql --password opensesame",
        "mysql --password [redacted:assignment]",
    ),
    (
        "run --token=plainword now",
        "run --token=[redacted:assignment] now",
    ),
    (
        "curl -u admin:hunter22 https://x",
        "curl -u admin:[redacted:assignment] https://x",
    ),
    (
        r#"curl -u "admin:hunter22" https://x"#,
        "curl -u [redacted:assignment] https://x",
    ),
    (
        "curl -uadmin:hunter22",
        "curl -uadmin:[redacted:assignment]",
    ),
    (
        "curl --user=admin:hunter22",
        "curl --user=admin:[redacted:assignment]",
    ),
    (
        "connect(user=u,password=pw,host=h)",
        "connect(user=u,password=[redacted:assignment],host=h)",
    ),
    (
        "token ghp_abcdefghijklmnopqrstuvwxyz0123456789 ok",
        "token [redacted:token] ok",
    ),
    (
        "key=sk-ant-api03-AbCdEf123456789012345",
        "key=[redacted:token]",
    ),
    ("sk_live_abcdefghijklmnop1234", "[redacted:token]"),
    ("xoxe-1-abcdefghij", "[redacted:token]"),
    ("id AKIAIOSFODNN7EXAMPLE", "id [redacted:token]"),
    (
        "export API_KEY=abc123def456 && run",
        "export API_KEY=[redacted:assignment] && run",
    ),
    (
        r#""password": "hunter2hunter2","#,
        r#""password": [redacted:assignment],"#,
    ),
    (
        r#"PASSWORD="my secret pass phrase""#,
        "PASSWORD=[redacted:assignment]",
    ),
    (
        r#"password: "correct horse battery staple""#,
        "password: [redacted:assignment]",
    ),
    (
        r#""auth": {"token": "abcdefgh1234"}"#,
        r#""auth": {"token": [redacted:assignment]}"#,
    ),
    (
        r#"{"user":"ann","api_key":"ak_9f8e7d6c5b4a"}"#,
        r#"{"user":"ann","api_key":[redacted:assignment]}"#,
    ),
    (
        "passphrase=opensesame99",
        "passphrase=[redacted:assignment]",
    ),
    ("pwd: s3cr3tpw", "pwd: [redacted:assignment]"),
    (
        "X-Api-Key: 9f8e7d6c5b4a3210",
        "X-Api-Key: [redacted:assignment]",
    ),
    (
        "accessToken=eyJhbGciOiJIUzI1NiJ9",
        "accessToken=[redacted:assignment]",
    ),
    (
        "mysql --password hunter2hunter2 -u root",
        "mysql --password [redacted:assignment] -u root",
    ),
    (
        "--password=hunter2hunter2",
        "--password=[redacted:assignment]",
    ),
    (
        "aws_secret_access_key = wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        "aws_secret_access_key = [redacted:assignment]",
    ),
    (
        "key 8vK2pQ/7mLr4Vt9Wn3Yb+6Hc1Jd5Fg0SaEkRu2Ti",
        "key [redacted:high-entropy]",
    ),
    (
        "postgres://admin:hunter2hunter2@db.example.com:5432/app",
        "postgres://admin:[redacted:url]@db.example.com:5432/app",
    ),
    (
        "Authorization: Bearer abcdefghijklmnopqrstuvwxyz",
        "Authorization: [redacted:assignment]",
    ),
    (
        "Authorization: Basic dXNlcjpwYXNzd29yZA==",
        "Authorization: [redacted:assignment]",
    ),
    (
        "curl -H 'x: y' Bearer abcdefghijklmnopqrstuvwxyz",
        "curl -H 'x: y' Bearer [redacted:bearer]",
    ),
    (
        "before\n-----BEGIN OPENSSH PRIVATE KEY-----\nAAAAB3Nza\n-----END OPENSSH PRIVATE KEY-----\nafter",
        "before\n[redacted:private-key]\nafter",
    ),
    (
        r"-----BEGIN RSA PRIVATE KEY-----\nMIIEow\n-----END RSA PRIVATE KEY-----",
        "[redacted:private-key]",
    ),
];

const KEEP: &[&str] = &[
    "password = input()",
    "if password==expected:",
    "export TOKEN=$GITHUB_TOKEN",
    "curl -u $USER:$PASS https://x",
    "Author: Ada Lovelace",
    "max_tokens: 100000",
    r#""input_tokens": 123456"#,
    "tokenizer=cl100k_base",
    "token: string",
    "fix: secret: rotation",
    "it's fine, the password is in the vault",
    "branch=feat/x",
    "npm_config_registry=https://registry.npmjs.org/",
    "npm_package_version=1.2.3",
    "ASIA_PACIFIC_SOUTHEAST_1",
    "aVeryLongCamelCaseIdentifierNameForTestingPurposesOk",
    "/nix/store/0c7cm3lnv6x9a8f5dqx1zrk2l3bxmh2s-python3-3.11.6",
    "API_KEY=$API_KEY",
    r#"curl -H "Authorization: Bearer $GITHUB_TOKEN" https://api.github.com"#,
    "toolu_bdrk_01ABCdefGHIjklMNOpqrSTUvwx",
    "a91c2e7f3b0d4e5f6a7b8c9d0e1f2a3b4c5d6e7f",
    "fc7b67f3-c2f6-4d55-9bde-87d0357aad2b",
    "/Users/user/.claude/projects/-tmp-project/fc7b67f3.jsonl",
    "https://github.com/acme/ledger-api/pull/912",
    "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----",
    r#"{"command": "pnpm test --filter api", "description": "Run tests"}"#,
];

#[test]
fn redacts_every_secret_in_the_corpus() {
    let mut failures = Vec::new();
    for (input, expected) in REDACT {
        let actual = redact(input);
        if actual != *expected {
            failures.push(format!(
                "  in:       {input}\n  expected: {expected}\n  actual:   {actual}"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "redaction mismatches:\n{}",
        failures.join("\n\n")
    );
}

#[test]
fn keeps_useful_text_unchanged() {
    let changed: Vec<String> = KEEP
        .iter()
        .filter_map(|input| {
            let actual = redact(input);
            (actual != *input).then(|| format!("  {input}\n  → {actual}"))
        })
        .collect();
    assert!(
        changed.is_empty(),
        "text that must survive was changed:\n{}",
        changed.join("\n")
    );
}

#[test]
fn structured_secret_fields_are_redacted_but_envelope_is_kept() {
    let event = json!({
        "session_id": "s1",
        "tool_use_id": "toolu_bdrk_01ABCdefGHIjklMNOpqrSTUvwx",
        "hook_event_name": "PreToolUse",
        "tool_input": {
            "password": "hunter2hunter2",
            "api_key": "shortsecret12",
            "env_ref": "$API_KEY",
            "headers": { "Authorization": "Basic dXNlcjpwYXNz" },
            "max_tokens": 100000,
            "command": "echo hi",
        },
    });
    let cleaned = clean_event(event);
    assert_eq!(
        cleaned["tool_use_id"],
        "toolu_bdrk_01ABCdefGHIjklMNOpqrSTUvwx"
    );
    let input = &cleaned["tool_input"];
    assert_eq!(input["password"], "[redacted:field]");
    assert_eq!(input["api_key"], "[redacted:field]");
    assert_eq!(input["headers"]["Authorization"], "[redacted:field]");
    assert_eq!(input["env_ref"], "$API_KEY");
    assert_eq!(input["max_tokens"], 100000);
    assert_eq!(input["command"], "echo hi");
}

#[test]
fn any_value_under_a_secret_key_is_redacted() {
    let cleaned = clean_event(serde_json::json!({
        "pin": { "password": 123456, "token": { "value": "plainvalue" } },
        "secret": null,
        "api_key": "",
    }));
    assert_eq!(cleaned["pin"]["password"], "[redacted:field]");
    assert_eq!(cleaned["pin"]["token"], "[redacted:field]");
    assert!(cleaned["secret"].is_null());
    assert_eq!(cleaned["api_key"], "");
}

#[test]
fn oversized_lines_keep_the_envelope() {
    let edits: Vec<_> = (0..200)
        .map(|i| json!({ "old_string": format!("{i}{}", "a".repeat(3_000)), "new_string": "b" }))
        .collect();
    let event = json!({
        "session_id": "s1",
        "prompt_id": "p1",
        "tool_use_id": "toolu_01",
        "hook_event_name": "PreToolUse",
        "tool_input": { "edits": edits },
    });
    let parsed: serde_json::Value =
        serde_json::from_str(&line(event.clone(), 7, Some("term-1"))).unwrap();
    assert_eq!(parsed["term"], "term-1");
    assert_eq!(parsed["event"]["prompt_id"], "p1");
    assert_eq!(parsed["event"]["tool_use_id"], "toolu_01");
    assert_eq!(parsed["event"]["hook_event_name"], "PreToolUse");
    assert!(parsed["oversized"]["bytes"].as_u64().unwrap() > 256 * 1024);

    // A terminal ID that isn't a plain ID is left out rather than stored.
    let odd: serde_json::Value =
        serde_json::from_str(&line(json!({ "session_id": "s1" }), 7, Some("../x"))).unwrap();
    assert!(odd.get("term").is_none());
}

#[test]
fn huge_single_line_input_is_fast() {
    let minified = "a=1;b:c,".repeat(500_000); // 4 MB, no whitespace
    let start = Instant::now();
    let out = clean(&minified);
    assert!(
        start.elapsed().as_millis() < 500,
        "took {:?}",
        start.elapsed()
    );
    assert!(out.chars().count() < STRING_LIMIT + 40);
    assert!(out.ends_with("chars]"));
}
