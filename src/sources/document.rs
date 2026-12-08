use super::*;

pub(super) fn read(argument: &str) -> std::result::Result<Loaded, obi::Problem> {
    obi::local(argument)?.loaded(argument)
}
