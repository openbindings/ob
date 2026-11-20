use super::{
    http::Transport,
    source::{LoadError, Read},
    *,
};
use openbindings_kind_description::*;
use serde_json::json;
use std::future::{Ready, ready};

pub(super) const DESCRIPTION: &str = include_str!("descriptor.json");

impl<T> KindDescriptor for OpenApi<T> {
    type Error = io::Error;
    type List<'a>
        = Ready<io::Result<Vec<KindSummary>>>
    where
        T: 'a;
    type Describe<'a>
        = Ready<io::Result<KindDescription>>
    where
        T: 'a;
    fn handle_list_kinds(&self, _: CancellationToken) -> Self::List<'_> {
        ready((|| {
            let descriptor = JsonValue::parse(DESCRIPTION).map_err(io::Error::other)?;
            let supports = descriptor
                .get("supports")
                .ok_or_else(|| CARRIER.operational())?;
            let summary = object([("kind", exact(&KIND)?), ("supports", supports.to_owned())])?;
            Ok(vec![
                KindSummary::from_json(summary).map_err(io::Error::other)?,
            ])
        })())
    }
    fn handle_describe_kind(
        &self,
        req: DescribeKindRequest,
        _: CancellationToken,
    ) -> Self::Describe<'_> {
        ready((|| {
            if req.kind().as_str() != Some(KIND) {
                return Err(io::Error::other("Unknown OpenAPI kind."));
            }
            KindDescription::from_json(JsonValue::parse(DESCRIPTION).map_err(io::Error::other)?)
                .map_err(io::Error::other)
        })())
    }
}
impl From<Problem> for io::Error {
    fn from(p: Problem) -> Self {
        p.operational()
    }
}
impl From<LoadError> for CheckFailure<io::Error> {
    fn from(e: LoadError) -> Self {
        match e {
            LoadError::Challenge(c) => Self::ContextRequired(c),
            LoadError::Operational(_, message) => Self::Operational(io::Error::other(message)),
            LoadError::Invalid(p) => {
                match exact(&json!({"code":p.0,"message":p.1}))
                    .and_then(|v| CheckRejection::from_json(v).map_err(|_| CARRIER))
                {
                    Ok(r) => Self::Rejected(r),
                    Err(err) => Self::Operational(err.into()),
                }
            }
        }
    }
}
impl<T: Transport> SourceChecker for OpenApi<T> {
    type Error = io::Error;
    type Check<'a>
        = Job<'a, std::result::Result<CheckedSource, CheckFailure<Self::Error>>>
    where
        T: 'a;
    fn handle_check_source(
        &self,
        req: CheckSourceRequest,
        _: CancellationToken,
    ) -> Self::Check<'_> {
        Box::pin(async move {
            let source = self
                .load(
                    req.kind().as_str().unwrap_or_default(),
                    req.data(),
                    req.context().as_ref(),
                    None,
                    Read::Fresh,
                )
                .await?;
            let value = object([
                (
                    "kind",
                    exact(&KIND).map_err(|p| CheckFailure::Operational(p.into()))?,
                ),
                (
                    "description",
                    exact(&source.description).map_err(|p| CheckFailure::Operational(p.into()))?,
                ),
                ("data", source.data),
            ])
            .map_err(|p| CheckFailure::Operational(p.into()))?;
            CheckedSource::from_json(value).map_err(|_| CheckFailure::Operational(CARRIER.into()))
        })
    }
}
