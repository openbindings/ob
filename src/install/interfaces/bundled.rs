//! The applications that come inside this ob: ordinary documents and the
//! commands each starts with. Coming with ob gives one no permission and no
//! sign-in, and it runs as a document of anyone's does. Only this is known of
//! it: the ob that its source names is this one, and not the first in `PATH`.
//! They are part of the program, so they are here whatever has happened to
//! ob's files.
use super::{
    Origin, Registration,
    exposure::{Address, Exposure},
    paths::Path,
    registration::fingerprint,
};
use openbindings::{ConformantDocument, Source};

/// This build of ob. Another that comes with applications of its own has
/// another name here, so that theirs are never taken for these.
pub(super) const DISTRIBUTION: &str = "ob";

pub(super) struct Bundled {
    pub name: &'static str,
    pub document: &'static str,
    /// Paths, each with the operation at it, or none for all of them.
    commands: &'static [(&'static str, Option<&'static str>)],
}

/// The key of the source, in each of these documents, whose tool is this ob.
const ITSELF: &str = "ob";

/// The runtime's own OBI, `interface:runtime`. It is always there, so it is no
/// registration, and nothing restores, exposes or removes it.
pub(super) static RUNTIME: Bundled = Bundled {
    name: "runtime",
    document: include_str!("bundled/runtime.obi.json"),
    commands: &[],
};

/// One, as an example. How the tools of ob divide into applications is open.
pub(super) static ALL: [Bundled; 1] = [Bundled {
    name: "documents",
    document: include_str!("bundled/documents.obi.json"),
    commands: &[("docs", None)],
}];

pub(super) fn named(name: &str) -> Option<&'static Bundled> {
    ALL.iter().find(|bundled| bundled.name == name)
}
/// Whether this ob comes with exactly the document that is registered, as the
/// record says. A name proves nothing, since anyone may use it.
pub(super) fn current(registration: &Registration) -> bool {
    shipped(registration).is_some()
}
pub(super) fn shipped(registration: &Registration) -> Option<&'static Bundled> {
    (ALL.iter().chain([&RUNTIME])).find(|bundled| {
        registration.origin == bundled.origin() && registration.digest == bundled.digest()
    })
}
/// The application that starts with a command at `path`, above it or below.
pub(super) fn holder(path: &Path) -> Option<&'static Bundled> {
    let holds = |bundled: &&Bundled| {
        let mut own = bundled.exposures().into_iter();
        own.any(|own| own.address.overlaps(path))
    };
    ALL.iter().find(holds)
}
/// The application whose command these words start with, and that command.
pub(super) fn leading(words: &[String]) -> Option<(&'static Bundled, Path)> {
    ALL.iter().find_map(|bundled| {
        let mut own = bundled.exposures().into_iter();
        let own = own.find(|own| words.starts_with(own.address.words()))?;
        Some((bundled, own.address))
    })
}
impl Bundled {
    pub fn document(&self) -> ConformantDocument {
        crate::document_limits::validate(self.document.as_bytes())
            .ok()
            .and_then(|validation| validation.conformant())
            .expect("a document that comes with ob is conformant")
    }
    pub fn digest(&self) -> String {
        fingerprint(self.document.as_bytes())
    }
    /// Whether the tool of `source` is this ob: it is the very source that this
    /// document ships.
    pub fn is_run_by(&self, source: &Source) -> bool {
        let document = self.document();
        let own = (source.key() == ITSELF).then(|| document.source(ITSELF));
        own.flatten().is_some_and(|own| {
            let same = match (own.data(), source.data()) {
                (Some(own), Some(data)) => {
                    own.to_owned().semantic_eq(&data.to_owned()) == Some(true)
                }
                (own, data) => own.is_none() && data.is_none(),
            };
            same && own.kind() == source.kind()
        })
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
            distribution: DISTRIBUTION.into(),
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
