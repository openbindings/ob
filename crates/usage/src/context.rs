//! Binding context (US77-084, US77-085).
use crate::Refusal;
use openbindings::JsonRef;
use std::path::{Path, PathBuf};

#[derive(Debug, Default)]
pub struct Context {
    pub program: Option<PathBuf>,
    pub folder: Option<PathBuf>,
    pub environment: Option<Vec<(String, String)>>,
}

/// Read the three members. Any other means nothing.
pub fn read(context: Option<JsonRef<'_>>) -> Result<Context, Refusal> {
    let Some(context) = context else {
        return Ok(Context::default());
    };
    let path = |member| {
        let path = context.get(member).map(|value| {
            let path = value.as_str().filter(|path| !path.contains('\0'));
            let path = path.filter(|path| Path::new(&**path).is_absolute());
            let path = path.map(|path| PathBuf::from(&*path));
            path.ok_or_else(|| wrong(member, "an absolute path"))
        });
        path.transpose()
    };
    Ok(Context {
        program: path("program")?,
        folder: path("folder")?,
        environment: match context.get("environment") {
            None => None,
            Some(value) => Some(
                variables(value)
                    .ok_or_else(|| wrong("environment", "an object of variable names and texts"))?,
            ),
        },
    })
}

fn variables(value: JsonRef<'_>) -> Option<Vec<(String, String)>> {
    let mut variables: Vec<(String, String)> = Vec::new();
    for member in value.members()? {
        let (name, text) = (member.name.as_str()?, member.value.as_str()?);
        if name.is_empty() || name.contains(['=', '\0']) || text.contains('\0') {
            return None;
        }
        // The last of two equal names counts.
        variables.retain(|(earlier, _)| *earlier != name);
        variables.push((name.into_owned(), text.into_owned()));
    }
    Some(variables)
}

fn wrong(member: &str, allowed: &str) -> Refusal {
    Refusal::cannot(format!("{member} in context must be {allowed}"))
}
