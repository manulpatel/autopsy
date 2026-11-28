//! Writing the bundle to disk. The only file in the recorder that writes files.
use std::path::{Path, PathBuf};

use autopsy_core::{Bundle, BundleError, ValidationError};
use thiserror::Error;

/// Why the recording could not become a `.autopsy` file.
#[derive(Debug, Error)]
pub enum ExportError {
    /// No complete 10-second bucket exists yet.
    #[error("nothing usable was recorded: no complete 10-second bucket yet (no file written)")]
    NothingRecorded,
    /// The data breaks a bundle rule. A bug or a limit, never a silent bad file.
    #[error("the recorded data breaks a bundle rule: {0}")]
    Invalid(#[from] ValidationError),
    #[error("could not encode the bundle: {0}")]
    Encode(#[from] BundleError),
    #[error("could not write {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Write `bundle` to `path`, all or nothing.
///
/// We write `<path>.tmp` first and then rename it over `path`. A rename is
/// atomic on one file system, so a crash or a full disk can never leave a
/// half-written `.autopsy` file where a good one is expected.
pub fn write_bundle(path: &Path, bundle: &Bundle) -> Result<(), ExportError> {
    let bytes = bundle.encode()?;
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(".tmp");
    let tmp = PathBuf::from(tmp_name);
    let write_error = |source| ExportError::Write {
        path: path.to_path_buf(),
        source,
    };
    if let Err(source) = std::fs::write(&tmp, &bytes) {
        return Err(write_error(source));
    }
    if let Err(source) = std::fs::rename(&tmp, path) {
        // Best effort: do not leave the temporary file behind.
        let _ = std::fs::remove_file(&tmp);
        return Err(write_error(source));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use autopsy_core::synth::{generate, SynthConfig};

    use super::*;

    #[test]
    fn writes_a_file_that_decodes_to_the_same_bundle_and_leaves_no_tmp() {
        let incident = generate(&SynthConfig::default()).expect("synth");
        let dir = std::env::temp_dir().join(format!("autopsy-export-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("out.autopsy");
        write_bundle(&path, &incident.bundle).expect("write");
        let back = Bundle::decode(&std::fs::read(&path).expect("read")).expect("decode");
        assert_eq!(back, incident.bundle);
        assert!(!dir.join("out.autopsy.tmp").exists());
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn an_unwritable_path_is_an_error_not_a_panic() {
        let incident = generate(&SynthConfig::default()).expect("synth");
        let path = Path::new("/definitely/not/a/directory/out.autopsy");
        assert!(matches!(
            write_bundle(path, &incident.bundle),
            Err(ExportError::Write { .. })
        ));
    }
}
