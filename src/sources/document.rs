use super::*;

pub(super) fn read(argument: &str) -> Result<Loaded> {
    if obi::is_url(argument) {
        return crate::document_url::read(argument)?
            .loaded(argument)
            .map_err(|p| crate::error::Error::from(p).into());
    }
    obi::Reader::default()
        .read(argument)
        .map_err(|p| crate::error::Error::from(p).into())
}
