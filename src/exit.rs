//! Exit statuses (spine, R8) and how the statuses of several documents
//! combine: a cancellation stops the command; otherwise 2, 3, 1, 4, then 0.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    /// 0: done, or yes.
    Done,
    /// 1: a definite no.
    No,
    /// 2: ob could not do what was asked as given.
    Trouble,
    /// 3: refused.
    Refused,
    /// 4: no verdict.
    NoVerdict,
    /// 130: an interrupted command.
    Cancelled,
}

impl Status {
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Done => 0,
            Self::No => 1,
            Self::Trouble => 2,
            Self::Refused => 3,
            Self::NoVerdict => 4,
            Self::Cancelled => 130,
        }
    }

    fn seriousness(self) -> u8 {
        match self {
            Self::Done => 0,
            Self::NoVerdict => 1,
            Self::No => 2,
            Self::Refused => 3,
            Self::Trouble => 4,
            Self::Cancelled => 5,
        }
    }

    /// The more serious of two statuses.
    pub(crate) fn and(self, other: Self) -> Self {
        if other.seriousness() > self.seriousness() {
            other
        } else {
            self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Status::*;

    #[test]
    fn the_most_serious_status_wins() {
        let order = [Cancelled, Trouble, Refused, No, NoVerdict, Done];
        for (index, status) in order.iter().enumerate() {
            for later in &order[index..] {
                assert_eq!(status.and(*later), *status);
                assert_eq!(later.and(*status), *status);
            }
        }
    }
}
