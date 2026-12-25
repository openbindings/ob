//! What `ob source add --from` makes of a Usage file: its text, as `document`
//! in the source's data (US77-009). The kind's check then takes the data as
//! `--data` gives it. Operations and bindings stay the author's to write.
use crate::{
    kinds::{
        DESCRIPTION, DescriptionError as Error, DescriptionHints, DescriptionInput,
        DescriptionReader, DescriptionText, Ingested, Recognised, Retrieval,
    },
    text,
};
use ob_usage::KIND;
use openbindings::JsonValue;

pub(super) struct Reader;

/// The text of a Usage file without a byte order mark, or why it is none.
fn usage(file: &[u8]) -> Result<&str, String> {
    let file = file.strip_prefix(b"\xef\xbb\xbf").unwrap_or(file);
    ob_usage::read(file).map_err(|why| why.message)?;
    str::from_utf8(file).map_err(|why| why.to_string())
}

impl DescriptionReader for Reader {
    fn recognise(&self, text: DescriptionText<'_>) -> Option<Recognised> {
        let DescriptionText::Unparsed(file) = text else {
            return None;
        };
        usage(file).ok().map(|_| Recognised {
            kind: KIND,
            message: "it is a Usage file, which a source of an OBI can hold",
        })
    }

    fn ingest(&self, input: &DescriptionInput<'_>) -> Result<Option<Ingested>, Error> {
        let what = input.shown;
        let file = match usage(input.bytes) {
            Ok(file) => file,
            Err(why) if input.named == Some(KIND) => {
                return Err(Error::usage(format!(
                    "{KIND} cannot take {what}: {}; nothing was written",
                    text::visible(&why)
                )));
            }
            // Only --kind asks this kind alone, and then its reason counts.
            Err(_) => return Ok(None),
        };
        if input.location != input.served {
            return Err(Error::usage(format!(
                "{what} is a Usage file, whose source keeps its text and no location; omit --location"
            )));
        }
        if let Some(kept) = input.kept.filter(|kept| *kept != KIND)
            && input.named.is_none()
        {
            let key = text::visible(input.key);
            return Err(Error::refuse(format!(
                "{what} is a Usage file, which {} does not read, and source {key} keeps its kind unless --kind names another; nothing was written",
                text::visible(kept)
            ))
            .hint(format!(
                "review every binding on source {key}, then give --kind {KIND} to change its kind deliberately"
            )));
        }
        let data = serde_json::json!({ "document": file }).to_string();
        let data = JsonValue::parse(data).map_err(|why| {
            Error::usage(format!(
                "cannot hold {what} in a source: {why}; nothing was written"
            ))
        })?;
        Ok(Some(Ingested {
            kind: KIND,
            data,
            warnings: Vec::new(),
        }))
    }

    fn retrieval(&self) -> &'static Retrieval {
        &DESCRIPTION
    }

    fn sign_in(&self, _: &str, _: &dyn DescriptionHints) -> String {
        "fetch the file with a tool that can sign in, and give it to --from -".into()
    }

    fn add_hint(&self, command: &str) -> String {
        format!("{command} adds the Usage 7.7 file of a command-line program, under {KIND}")
    }
}
