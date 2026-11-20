use super::*;

pub(super) fn read(argument: &str) -> Result<Loaded> {
    obi::Reader::default()
        .read(argument)
        .map_err(|p| crate::error::Error::from(p).into())
}
