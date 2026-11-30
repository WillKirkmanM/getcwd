use clap::Parser;
use std::process::ExitCode;

#[derive(Debug, Parser)]
#[command(
    version,
    about = "Resolve the physical working directory and compare it with PWD"
)]
struct Arguments {
    #[arg(
        long,
        default_value = "256",
        value_parser = positive_size,
        help = "Initial directory buffer size in bytes"
    )]
    buffer_size: usize,
}

fn positive_size(value: &str) -> Result<usize, String> {
    value
        .parse::<usize>()
        .ok()
        .filter(|size| *size > 0)
        .ok_or_else(|| {
            "buffer size must be a positive integer within the platform's range".to_owned()
        })
}

#[cfg(target_os = "linux")]
mod linux {
    use std::env;
    use std::ffi::{OsStr, OsString, c_char};
    use std::fs;
    use std::io;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;

    unsafe extern "C" {
        fn getcwd(buffer: *mut c_char, size: usize) -> *mut c_char;
    }

    pub fn physical_directory(initial_size: usize) -> io::Result<PathBuf> {
        let mut size = initial_size;
        let mut buffer = Vec::<u8>::new();

        loop {
            buffer.clear();
            buffer.try_reserve_exact(size).map_err(|error| {
                io::Error::other(format!(
                    "cannot allocate {size}-byte directory buffer: {error}"
                ))
            })?;
            buffer.resize(size, 0);

            let result = unsafe { getcwd(buffer.as_mut_ptr().cast(), buffer.len()) };
            if !result.is_null() {
                let length = buffer.iter().position(|byte| *byte == 0).ok_or_else(|| {
                    io::Error::other("getcwd returned a directory without a terminating null byte")
                })?;
                buffer.truncate(length);
                let path = PathBuf::from(OsString::from_vec(buffer));
                if !path.is_absolute() {
                    return Err(io::Error::other(
                        "getcwd returned a non-absolute directory; the working directory may be unreachable",
                    ));
                }
                return Ok(path);
            }

            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(34) {
                return Err(error);
            }
            size = size.checked_mul(2).ok_or_else(|| {
                io::Error::other("directory buffer size exceeds the platform's range")
            })?;
        }
    }

    #[derive(Debug)]
    enum PwdStatus {
        Identical,
        SameDirectory,
        Stale,
        Inaccessible(io::Error),
    }

    fn classify_pwd(physical: &Path, pwd: &OsStr) -> PwdStatus {
        let inherited = match fs::metadata(Path::new(pwd)) {
            Ok(metadata) => metadata,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                return PwdStatus::Stale;
            }
            Err(error) => return PwdStatus::Inaccessible(error),
        };
        if !inherited.is_dir() {
            return PwdStatus::Stale;
        }

        let current = match fs::metadata(".") {
            Ok(metadata) => metadata,
            Err(error) => return PwdStatus::Inaccessible(error),
        };
        if inherited.dev() != current.dev() || inherited.ino() != current.ino() {
            PwdStatus::Stale
        } else if physical.as_os_str() == pwd {
            PwdStatus::Identical
        } else {
            PwdStatus::SameDirectory
        }
    }

    pub fn run(buffer_size: usize) -> Result<ExitCode, String> {
        let physical = physical_directory(buffer_size)
            .map_err(|error| format!("cannot resolve the physical working directory: {error}"))?;
        println!("Physical directory: {}", physical.display());

        let Some(pwd) = env::var_os("PWD") else {
            println!("PWD: unset");
            return Ok(ExitCode::SUCCESS);
        };
        println!("PWD: {}", Path::new(&pwd).display());
        match classify_pwd(&physical, &pwd) {
            PwdStatus::Identical => println!("PWD status: identical"),
            PwdStatus::SameDirectory => {
                println!("PWD status: a different path to the same directory");
            }
            PwdStatus::Stale => println!("PWD status: stale"),
            PwdStatus::Inaccessible(error) => {
                println!("PWD status: inaccessible");
                return Err(format!(
                    "cannot compare PWD with the working directory: {error}"
                ));
            }
        }
        Ok(ExitCode::SUCCESS)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn one_byte_buffer_grows_to_resolve_directory() {
            let small = physical_directory(1).expect("one-byte buffer should grow");
            let normal = physical_directory(256).expect("directory should resolve");
            assert!(small.is_absolute());
            assert_eq!(small, normal);
        }

        #[test]
        fn physical_path_is_identical_and_dot_is_an_alternative_path() {
            let physical = physical_directory(1).expect("directory should resolve");
            assert!(matches!(
                classify_pwd(&physical, physical.as_os_str()),
                PwdStatus::Identical
            ));
            assert!(matches!(
                classify_pwd(&physical, OsStr::new(".")),
                PwdStatus::SameDirectory
            ));
        }

        #[test]
        fn empty_pwd_is_stale() {
            let physical = physical_directory(1).expect("directory should resolve");
            assert!(matches!(
                classify_pwd(&physical, OsStr::new("")),
                PwdStatus::Stale
            ));
        }
    }
}

fn main() -> ExitCode {
    let arguments = Arguments::parse();

    #[cfg(target_os = "linux")]
    let result = linux::run(arguments.buffer_size);

    #[cfg(not(target_os = "linux"))]
    let result: Result<ExitCode, String> = {
        let _ = arguments;
        Err("unsupported platform: getcwd requires Linux".to_owned())
    };

    match result {
        Ok(status) => status,
        Err(error) => {
            eprintln!("getcwd: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_size_defaults_to_256() {
        let arguments = Arguments::try_parse_from(["getcwd"]).expect("defaults should parse");
        assert_eq!(arguments.buffer_size, 256);
    }

    #[test]
    fn one_byte_buffer_is_accepted() {
        let arguments = Arguments::try_parse_from(["getcwd", "--buffer-size", "1"])
            .expect("positive buffer size should parse");
        assert_eq!(arguments.buffer_size, 1);
    }

    #[test]
    fn invalid_buffer_sizes_are_rejected() {
        for value in [
            "0",
            "-1",
            "",
            "abc",
            "1.5",
            "999999999999999999999999999999",
        ] {
            assert!(
                Arguments::try_parse_from(["getcwd", "--buffer-size", value]).is_err(),
                "accepted invalid buffer size {value:?}"
            );
        }
    }
}
