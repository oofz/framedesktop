//! Command line. A distribution build knows only `--help`. The other
//! switches are measurement tools behind the `dev` feature; without it they
//! read as unknown and print the usage.

#[derive(Default)]
pub struct Args {
    pub help: bool,
    #[cfg(feature = "dev")]
    dev: Dev,
}

#[cfg(feature = "dev")]
#[derive(Default)]
struct Dev {
    pattern: bool,
    host: Option<String>,
    key: Option<[u8; 32]>,
    decode_file: Option<String>,
    pair: Option<String>,
}

impl Args {
    pub fn parse() -> Self {
        Self::from_args(std::env::args().skip(1))
    }

    pub fn from_args(args: impl IntoIterator<Item = String>) -> Self {
        let mut out = Self::default();
        let mut iter = args.into_iter();
        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "--help" | "-h" => out.help = true,
                #[cfg(feature = "dev")]
                "--dev" => {}
                #[cfg(feature = "dev")]
                "--pattern" => out.dev.pattern = true,
                #[cfg(feature = "dev")]
                "--host" => out.dev.host = iter.next(),
                #[cfg(feature = "dev")]
                "--key" => out.dev.key = iter.next().as_deref().and_then(framedesktop_protocol::parse_key),
                #[cfg(feature = "dev")]
                other if other.starts_with("--key=") => out.dev.key = framedesktop_protocol::parse_key(&other[6..]),
                #[cfg(feature = "dev")]
                "--decode-file" => out.dev.decode_file = iter.next(),
                #[cfg(feature = "dev")]
                "--pair" => out.dev.pair = iter.next(),
                _ => out.help = true,
            }
        }
        out
    }
}

#[cfg(feature = "dev")]
impl Args {
    /// `--pattern`: a still test card, no network.
    pub fn pattern(&self) -> bool {
        self.dev.pattern
    }

    pub fn host(&self) -> Option<String> {
        self.dev.host.clone()
    }

    /// `--key`: a stream key on the command line instead of a paired secret.
    pub fn key(&self) -> Option<[u8; 32]> {
        self.dev.key
    }

    pub fn decode_file(&self) -> Option<&str> {
        self.dev.decode_file.as_deref()
    }

    /// `--pair <code>`: pair from a shell instead of the headset menu.
    pub fn pair(&self) -> Option<&str> {
        self.dev.pair.as_deref()
    }
}

#[cfg(not(feature = "dev"))]
impl Args {
    #[inline(always)]
    pub fn pattern(&self) -> bool {
        false
    }

    #[inline(always)]
    pub fn host(&self) -> Option<String> {
        None
    }

    #[inline(always)]
    pub fn key(&self) -> Option<[u8; 32]> {
        None
    }

    #[inline(always)]
    pub fn decode_file(&self) -> Option<&str> {
        None
    }

    #[inline(always)]
    pub fn pair(&self) -> Option<&str> {
        None
    }
}

#[cfg(feature = "dev")]
pub fn print_usage() {
    eprintln!(
        "framedesktop-client\n\
         framedesktop-client --dev\n\
         framedesktop-client --pattern\n\
         framedesktop-client --host 192.0.2.10:27500 --key <64 hex chars>\n\
         framedesktop-client --pair <6-digit code> [--host 192.0.2.10:27500]\n\
         framedesktop-client --dev --decode-file <raw Annex-B .hevc>"
    );
}

#[cfg(not(feature = "dev"))]
pub fn print_usage() {
    eprintln!("framedesktop-client\nStart it from the Steam library. Pair from the headset menu.");
}

#[cfg(test)]
mod tests {
    use super::Args;

    fn parse(args: &[&str]) -> Args {
        Args::from_args(args.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn no_arguments_start_the_client() {
        let args = parse(&[]);
        assert!(!args.help);
        assert!(!args.pattern());
        assert_eq!(args.key(), None);
        assert_eq!(args.host(), None);
    }

    #[cfg(not(feature = "dev"))]
    #[test]
    fn a_distribution_build_treats_dev_switches_as_unknown() {
        let key = "00".repeat(32);
        let args = parse(&["--dev", "--pattern", "--host", "198.51.100.1:27500", "--key", &key, "--pair", "123456"]);
        assert!(args.help);
        assert!(!args.pattern());
        assert_eq!(args.key(), None);
        assert_eq!(args.host(), None);
        assert_eq!(args.pair(), None);
    }

    #[cfg(feature = "dev")]
    #[test]
    fn a_dev_build_reads_the_measurement_switches() {
        let key = "11".repeat(32);
        let args = parse(&["--dev", "--pattern", "--host", "198.51.100.1:27500", "--key", &key, "--decode-file", "a.hevc"]);
        assert!(!args.help);
        assert!(args.pattern());
        assert_eq!(args.host().as_deref(), Some("198.51.100.1:27500"));
        assert_eq!(args.key(), Some([0x11; 32]));
        assert_eq!(args.decode_file(), Some("a.hevc"));
    }
}
