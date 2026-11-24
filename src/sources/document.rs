use super::*;

pub(super) fn read(argument: &str) -> Result<Loaded> {
    obi::Reader::default().read(argument).map_err(Error::from)
}
