use asnoryn_config::{Config, ENV_FILE_KEY};

#[test]
fn require_fails_when_env_file_path_not_found() {
    unsafe {
        std::env::set_var(ENV_FILE_KEY, "/nonexistent/asnoryn.env");
    }

    let err = Config::require("ANY_KEY").unwrap_err();
    assert!(err.to_string().contains("/nonexistent/asnoryn.env"));
}
