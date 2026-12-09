#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub name: String,
    pub age: u32,
}

impl User {
    pub fn new(name: &str, age: u32) -> Self {
        Self {
            name: name.to_string(),
            age,
        }
    }

    /// "Ada (36)"
    pub fn describe(&self) -> String {
        format!("{} ({})", self.name, self.age)
    }
}
