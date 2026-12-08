//! Prints the JSON schema of `ToolCall`, i.e. exactly what the model is held to.
//!
//! Run it with: `cargo run -p anvil-tools --example schema`

use anvil_tools::ToolCall;

fn main() -> Result<(), serde_json::Error> {
    let schema = schemars::schema_for!(ToolCall);
    println!("{}", serde_json::to_string_pretty(&schema)?);
    Ok(())
}
