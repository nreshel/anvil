#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub name: String,
    pub age: u32,
    pub email: Option<String>,
}

impl User {
    pub fn new(name: &str, age: u32) -> Self {
        Self {
            name: name.to_string(),
            age,
            email: None,
        }
    }

    pub fn with_email(mut self, email: &str) -> Self {
        self.email = Some(email.to_string());
        self
    }

    /// "Ada (36)", or "Ada (36) <ada@example.com>" with an email.
    pub fn describe(&self) -> String {
        match &self.email {
            Some(email) => format!("{} ({}) <{email}>", self.name, self.age),
            None => format!("{} ({})", self.name, self.age),
        }
    }
}
