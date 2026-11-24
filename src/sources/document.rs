use super::*;

pub(super) fn read(argument: &str) -> Result<Loaded> {
    Ok(obi::local(argument)?.loaded(argument)?)
}
