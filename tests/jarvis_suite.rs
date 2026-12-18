//! Stage 1 shape checks: Claude is the only brain, and nothing else is routable.
use jarvis::models::routing::{self, RoutingConfig};

const CLAUDE: &str = r#"
[routing]
speech = "disabled"
brain = "claude"
motor = "direct"
verify = "os"

[profiles.claude]
adapter = "anthropic"
api_key_env = "JARVIS_TEST_KEY"
"#;

#[test]
fn default_routes_are_local_and_need_no_credentials() {
    let models = routing::build_models(&RoutingConfig::default()).unwrap();
    assert!(!models.capabilities.speech_input);
    assert!(!models.capabilities.brain_audio_input);
}

#[test]
fn anthropic_profile_requires_its_key() {
    let config = RoutingConfig::from_toml_str(CLAUDE).unwrap();
    assert!(routing::build_models(&config).is_err());
}

#[test]
fn other_brain_providers_are_gone() {
    for adapter in ["deepseek-chat", "gemini-live", "openai-responses", "ollama", "aggregate"] {
        let toml = CLAUDE.replace("adapter = \"anthropic\"", &format!("adapter = \"{adapter}\""));
        let config = RoutingConfig::from_toml_str(&toml);
        // Parsing may succeed (adapter is a free string); building must not.
        if let Ok(config) = config {
            assert!(routing::build_models(&config).is_err(), "{adapter}");
        }
    }
}
