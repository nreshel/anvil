//! Your documents, for the assistant: what it's told about them, and its two
//! tools (`search_documents`, `read_document`).

use anvil_docs::{Found, IndexError, Library};
use anvil_llm::CancellationToken;
use anvil_tools::{DocumentsCall, ToolError, ToolOutput};

/// The files a step's line names.
const NAMED: usize = 3;

/// What the assistant's system prompt says about them.
pub(crate) fn guidance(library: &Library) -> String {
    let folders: Vec<_> = library
        .folders()
        .iter()
        .filter_map(|folder| Some(format!("\"{}\"", folder.file_name()?.to_string_lossy())))
        .collect();
    format!(
        "\n- search_documents finds passages in the user's own documents (the folders {}), and \
         read_document shows one of them. Use them when the answer may be in something they \
         wrote, saved or were sent: notes, plans, letters, contracts, bills. Then say only what \
         the documents say, and which file it's from. If it isn't in there, say so.",
        folders.join(", ")
    )
}

pub(crate) async fn run(
    library: Library,
    call: DocumentsCall,
    cancel: &CancellationToken,
) -> Result<ToolOutput, ToolError> {
    // It reads files, and may wait for what changed to be read first.
    let work = tokio::task::spawn_blocking(move || match call {
        DocumentsCall::SearchDocuments { query } => search(&library, &query),
        DocumentsCall::ReadDocument { file, page } => read(&library, &file, page),
    });
    tokio::select! {
        () = cancel.cancelled() => Err(ToolError::Cancelled),
        done = work => match done {
            Ok(result) => result,
            Err(error) => Err(ToolError::Rejected(error.to_string())),
        },
    }
}

/// What your documents say about `message`, before the model is asked
/// anything: a small one seldom thinks of looking by itself. None if nothing
/// in them fits it well. The search is as if the model had asked for it.
pub(crate) async fn suggest(
    library: Library,
    message: &str,
    cancel: &CancellationToken,
) -> Option<(DocumentsCall, ToolOutput)> {
    let message = message.to_string();
    let work = tokio::task::spawn_blocking(move || library.suggest(&message));
    let done = tokio::select! {
        () = cancel.cancelled() => return None,
        done = work => done.ok()?,
    };
    let (query, found) = done
        .inspect_err(|error| tracing::warn!(%error, "the documents weren't searched"))
        .ok()?;
    if found.is_empty() {
        return None;
    }
    let output = ToolOutput {
        summary: files(&found),
        text: passages(&found),
        exit_code: None,
    };
    Some((DocumentsCall::SearchDocuments { query }, output))
}

fn passages(found: &[Found]) -> String {
    let passages = found.iter().map(|found| {
        // Under its heading, unless the passage starts with it.
        let heading = if found.heading.is_empty() || found.text.starts_with('#') {
            String::new()
        } else {
            format!(", under \"{}\"", found.heading)
        };
        format!("--- {}{heading} ---\n{}", place(found), found.text)
    });
    passages.collect::<Vec<_>>().join("\n\n")
}

fn search(library: &Library, query: &str) -> Result<ToolOutput, ToolError> {
    let found = library.search(query).map_err(broken)?;
    let mut text = if found.is_empty() {
        let names = library.names(20).map_err(broken)?;
        format!(
            "Nothing in the user's documents has these words. Search once more with other words \
             for the same thing, or tell the user it isn't in their documents.\n{}",
            some_names(&names)
        )
    } else {
        format!(
            "The passages that fit best, from the user's documents. Not all of them need to be \
             about the question.\n\n{}",
            passages(&found)
        )
    };
    if let Some((done, all)) = library.status().reading {
        text.push_str(&format!(
            "\n\nAnvil is still reading the user's folders ({done} of {all} files), so something \
             may be missing. Tell them if you didn't find it."
        ));
    }
    Ok(ToolOutput {
        summary: files(&found),
        text,
        exit_code: None,
    })
}

fn read(library: &Library, file: &str, page: Option<u32>) -> Result<ToolOutput, ToolError> {
    let start = page.unwrap_or(1) as usize;
    let Some(reading) = library.read(file, start).map_err(broken)? else {
        let names = library.names(20).map_err(broken)?;
        return Err(ToolError::Rejected(format!(
            "There's no document called {file}, or more than one could be meant. Use its whole \
             name, as a search gives it.\n{}",
            some_names(&names)
        )));
    };
    let (first, last, all) = reading.pages;
    let pages = match (first, last) {
        _ if all <= 1 => "all of it".to_string(),
        (first, last) if first == last => format!("page {first} of {all}"),
        (first, last) => format!("pages {first} to {last} of {all}"),
    };
    let more = if last < all {
        format!("\n\n--- To read on: page {} ---", last + 1)
    } else {
        String::new()
    };
    Ok(ToolOutput {
        summary: format!("Read {}, {pages}", reading.name),
        text: format!("--- {}, {pages} ---\n{}{more}", reading.name, reading.text),
        exit_code: None,
    })
}

fn broken(error: IndexError) -> ToolError {
    ToolError::Rejected(error.to_string())
}

fn some_names(names: &[String]) -> String {
    if names.is_empty() {
        return "There are no documents in their folders yet.".into();
    }
    format!("Some of their documents: {}.", names.join(", "))
}

/// "Lease.pdf, page 3"
fn place(found: &Found) -> String {
    if found.place.is_empty() {
        found.name.clone()
    } else {
        format!("{}, {}", found.name, found.place)
    }
}

/// The step's line for people: where it found something.
fn files(found: &[Found]) -> String {
    let mut names: Vec<String> = Vec::new();
    for found in found {
        if !names.contains(&found.name) {
            names.push(found.name.clone());
        }
    }
    match names.len() {
        0 => "Found nothing".into(),
        count if count > NAMED => format!(
            "Found in {} and {} more",
            names[..NAMED].join(", "),
            count - NAMED
        ),
        _ => format!("Found in {}", names.join(", ")),
    }
}
