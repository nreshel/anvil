use crate::defaults;

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub host: String,
    pub port: u16,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            host: defaults::HOST.to_string(),
            port: defaults::PORT,
        }
    }
}

impl Config {
    /// "127.0.0.1:8080"
    pub fn address(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}
