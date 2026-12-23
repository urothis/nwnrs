/// Defensive byte bounds for one package source snapshot.
///
/// These limits belong to package resolution rather than the NWScript
/// compiler: the package resolver must bound untrusted workspace and overlay
/// data before a language frontend or compiler sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PackageSourceLimits {
    /// Maximum bytes loaded from any one source file or overlay.
    pub max_source_file_bytes:  usize,
    /// Maximum bytes loaded across one package root and its include graph.
    pub max_total_source_bytes: usize,
}

impl Default for PackageSourceLimits {
    fn default() -> Self {
        Self {
            max_source_file_bytes:  64 * 1024 * 1024,
            max_total_source_bytes: 1024 * 1024 * 1024,
        }
    }
}

impl PackageSourceLimits {
    /// Validates that one source can fit in the aggregate snapshot bound.
    ///
    /// # Errors
    ///
    /// Returns a description of an invalid limit relationship.
    pub fn validate(self) -> Result<(), &'static str> {
        if self.max_source_file_bytes == 0 {
            return Err("max_source_file_bytes must be non-zero");
        }
        if self.max_total_source_bytes < self.max_source_file_bytes {
            return Err("max_total_source_bytes must be at least max_source_file_bytes");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::PackageSourceLimits;

    #[test]
    fn default_package_limits_are_valid() {
        assert!(PackageSourceLimits::default().validate().is_ok());
    }

    #[test]
    fn package_limits_reject_zero_per_file_bound() {
        let limits = PackageSourceLimits {
            max_source_file_bytes:  0,
            max_total_source_bytes: 1,
        };
        assert_eq!(
            limits.validate(),
            Err("max_source_file_bytes must be non-zero")
        );
    }

    #[test]
    fn package_limits_reject_smaller_aggregate_bound() {
        let limits = PackageSourceLimits {
            max_source_file_bytes:  2,
            max_total_source_bytes: 1,
        };
        assert_eq!(
            limits.validate(),
            Err("max_total_source_bytes must be at least max_source_file_bytes")
        );
    }
}
