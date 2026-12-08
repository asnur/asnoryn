use asnoryn_config::{Config, ENV_FILE_KEY};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct FileConfig {
    file_host: String,
    file_port: u16,
}

#[test]
fn load_reads_file_from_env_file_path() {
    let path = std::env::temp_dir().join("asnoryn-config-test.env");
    std::fs::write(&path, "FILE_HOST=example.com\nFILE_PORT=4000\n").unwrap();

    unsafe {
        std::env::set_var(ENV_FILE_KEY, &path);
    }

    let config: FileConfig = Config::load().unwrap();
    assert_eq!(config.file_host, "example.com");
    assert_eq!(config.file_port, 4000);
}
