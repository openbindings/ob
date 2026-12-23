//! The applications that come inside this ob: ordinary documents and the
//! commands each starts with. Coming with ob gives one no permission, no
//! sign-in and no other way to run than a document of anyone's. They are part
//! of the program, so they are here whatever has happened to ob's files.
use super::{
    Origin,
    exposure::{Address, Exposure},
    paths::Path,
};
use openbindings::ConformantDocument;

pub(super) struct Bundled {
    pub name: &'static str,
    document: &'static str,
    /// Paths, each with the operation at it, or none for all of them.
    commands: &'static [(&'static str, Option<&'static str>)],
}

/// One, as an example. How the tools of ob divide into applications is open.
pub(super) static ALL: [Bundled; 1] = [Bundled {
    name: "documents",
    document: include_str!("bundled/documents.obi.json"),
    commands: &[("docs", None)],
}];

pub(super) fn named(name: &str) -> Option<&'static Bundled> {
    ALL.iter().find(|bundled| bundled.name == name)
}
/// The application whose own commands leave no room for `path`.
pub(super) fn keeper(path: &Path) -> Option<&'static Bundled> {
    let holds = |bundled: &&Bundled| {
        let mut own = bundled.exposures().into_iter();
        own.any(|own| own.address.overlaps(path))
    };
    ALL.iter().find(holds)
}
impl Bundled {
    pub fn document(&self) -> ConformantDocument {
        crate::document_limits::validate(self.document.as_bytes())
            .ok()
            .and_then(|validation| validation.conformant())
            .expect("a document that comes with ob is conformant")
    }
    pub fn exposures(&self) -> Vec<Exposure<Path>> {
        let exposure = |(path, operation): &(&str, Option<&str>)| Exposure {
            address: Path::read(path).expect("a path that comes with ob is one"),
            operation: operation.map(str::to_owned),
        };
        self.commands.iter().map(exposure).collect()
    }
    pub fn origin(&self) -> Origin {
        Origin::Bundled {
            name: self.name.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{exposure::conflicts, names};
    use super::*;

    /// Everything a restore needs holds before any file is looked at.
    #[test]
    fn what_comes_with_ob_can_be_restored() {
        let mut all: Vec<Exposure<Path>> = Vec::new();
        for bundled in &ALL {
            assert_eq!(names::refusal(bundled.name), None);
            assert!(std::ptr::eq(named(bundled.name).unwrap(), bundled));
            let document = bundled.document();
            for exposure in bundled.exposures() {
                if let Some(key) = &exposure.operation {
                    assert!(document.operation(key).is_some(), "{key}");
                }
                all.push(exposure);
            }
        }
        assert_eq!(conflicts(&[], Path::reserved, &all), []);
    }
}
