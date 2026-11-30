//! Command-line flags as Go's `flag` package reads them, for the tools that mirror Go's: one or two dashes before a
//! name, a value after `=` or in the next argument, a boolean flag that takes a value only after `=`, and parsing
//! that stops at the first argument that is not a flag or at `--`. The messages and the usage text are Go's.
//!
//! An argument is bytes, as it is to Go: it is never turned into text, so a directory whose name is not UTF-8
//! stays the directory that was named, and a flag's name may begin with any byte. What is written to the error
//! stream is the bytes that were given.

use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};

enum Kind {
    Bool,
    Text,
}

struct Flag {
    name: &'static str,
    usage: &'static str,
    kind: Kind,
    default: String,
    value: OsString,
}

/// Go's `flag.FlagSet`.
pub struct FlagSet {
    /// What the usage text calls the program.
    name: OsString,
    flags: Vec<Flag>,
    rest: Vec<OsString>,
}

/// Why parsing stopped. The message and the usage text have been written already.
#[derive(Debug, PartialEq, Eq)]
pub enum Stopped {
    /// `-h` or `-help` was given and is not a flag of the set. Go's `flag.ErrHelp`.
    Help,
    Failed,
}

impl FlagSet {
    pub fn new(name: &OsStr) -> FlagSet {
        FlagSet {
            name: name.to_os_string(),
            flags: Vec::new(),
            rest: Vec::new(),
        }
    }

    pub fn bool(&mut self, name: &'static str, usage: &'static str) {
        self.flags.push(Flag {
            name,
            usage,
            kind: Kind::Bool,
            default: "false".into(),
            value: "false".into(),
        });
    }

    pub fn text(&mut self, name: &'static str, default: &str, usage: &'static str) {
        self.flags.push(Flag {
            name,
            usage,
            kind: Kind::Text,
            default: default.into(),
            value: default.into(),
        });
    }

    /// The flag's value, as the bytes it was given.
    pub fn get(&self, name: &str) -> &OsStr {
        &self
            .flags
            .iter()
            .find(|f| f.name == name)
            .expect("a flag of the set")
            .value
    }

    pub fn is_set(&self, name: &str) -> bool {
        self.get(name) == "true"
    }

    /// The arguments after the flags. Go's `NArg` is their number.
    pub fn rest(&self) -> &[OsString] {
        &self.rest
    }

    /// Go's default usage: the heading and every flag in the order of the names.
    fn usage(&self, err: &mut dyn Write) {
        let mut text = b"Usage of ".to_vec();
        text.extend_from_slice(self.name.as_bytes());
        text.extend_from_slice(b":\n");
        let mut flags: Vec<&Flag> = self.flags.iter().collect();
        flags.sort_by_key(|f| f.name);
        for f in flags {
            let mut line = format!("  -{}", f.name);
            if matches!(f.kind, Kind::Text) {
                line.push_str(" string");
            }
            // Go keeps a one-letter boolean flag and its usage on one line.
            if line.len() <= 4 {
                line.push('\t');
            } else {
                line.push_str("\n    \t");
            }
            line.push_str(&f.usage.replace('\n', "\n    \t"));
            if matches!(f.kind, Kind::Text) && !f.default.is_empty() {
                line.push_str(&format!(" (default {:?})", f.default));
            }
            text.extend_from_slice(line.as_bytes());
            text.push(b'\n');
        }
        let _ = err.write_all(&text);
    }

    /// Writes the message, which ends with the bytes of `given`, and the usage text.
    fn fail(&self, err: &mut dyn Write, message: &str, given: &[u8]) -> Stopped {
        let mut line = message.as_bytes().to_vec();
        line.extend_from_slice(given);
        line.push(b'\n');
        let _ = err.write_all(&line);
        self.usage(err);
        Stopped::Failed
    }

    /// Go's `FlagSet.Parse` with `ContinueOnError`.
    pub fn parse(&mut self, args: &[OsString], err: &mut dyn Write) -> Result<(), Stopped> {
        let mut at = 0;
        while at < args.len() {
            let s = args[at].as_bytes();
            if s.len() < 2 || s[0] != b'-' {
                break;
            }
            let mut dashes = 1;
            if s[1] == b'-' {
                dashes = 2;
                if s.len() == 2 {
                    at += 1; // "--" ends the flags
                    break;
                }
            }
            let name = &s[dashes..];
            if name.is_empty() || name[0] == b'-' || name[0] == b'=' {
                return Err(self.fail(err, "bad flag syntax: ", s));
            }
            at += 1;
            // An "=" after the first byte of the name begins the value.
            let (name, given) = match name[1..].iter().position(|&c| c == b'=') {
                Some(i) => (&name[..i + 1], Some(&name[i + 2..])),
                None => (name, None),
            };
            let Some(index) = self.flags.iter().position(|f| f.name.as_bytes() == name) else {
                if name == b"help" || name == b"h" {
                    self.usage(err);
                    return Err(Stopped::Help);
                }
                return Err(self.fail(err, "flag provided but not defined: -", name));
            };
            let value: OsString = match (&self.flags[index].kind, given) {
                (Kind::Bool, None) => "true".into(),
                (Kind::Bool, Some(v)) => match v {
                    b"1" | b"t" | b"T" | b"TRUE" | b"true" | b"True" => "true".into(),
                    b"0" | b"f" | b"F" | b"FALSE" | b"false" | b"False" => "false".into(),
                    _ => {
                        // Go's `%q` of the value, then the name as it was given.
                        let mut message = format!("invalid boolean value {} for -", go_quote(v)).into_bytes();
                        message.extend_from_slice(name);
                        return Err(self.fail(err, "", &[&message[..], b": parse error"].concat()));
                    }
                },
                (Kind::Text, Some(v)) => OsString::from_vec(v.to_vec()),
                (Kind::Text, None) if at < args.len() => {
                    at += 1;
                    args[at - 1].clone()
                }
                (Kind::Text, None) => return Err(self.fail(err, "flag needs an argument: -", name)),
            };
            self.flags[index].value = value;
        }
        self.rest = args[at..].to_vec();
        Ok(())
    }
}

/// Go's `%q` of a string that may not be UTF-8.
fn go_quote(s: &[u8]) -> String {
    dostoevsky_format::goquote::quote_bytes(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set() -> FlagSet {
        let mut f = FlagSet::new(OsStr::new("tool"));
        f.text("data", "", "the directory");
        f.text("mode", "verify", "what to do");
        f.bool("repair", "repair it");
        f.bool("v", "say more");
        f
    }

    fn parsed_bytes(args: &[&[u8]]) -> (FlagSet, Result<(), Stopped>, Vec<u8>) {
        let mut f = set();
        let mut err = Vec::new();
        let args: Vec<OsString> = args.iter().map(|a| OsString::from_vec(a.to_vec())).collect();
        let outcome = f.parse(&args, &mut err);
        (f, outcome, err)
    }

    fn parsed(args: &[&str]) -> (FlagSet, Result<(), Stopped>, String) {
        let args: Vec<&[u8]> = args.iter().map(|a| a.as_bytes()).collect();
        let (f, outcome, err) = parsed_bytes(&args);
        (f, outcome, String::from_utf8(err).unwrap())
    }

    const USAGE: &str = "Usage of tool:\n  -data string\n    \tthe directory\n  -mode string\n    \twhat to do (default \"verify\")\n  -repair\n    \trepair it\n  -v\tsay more\n";

    #[test]
    fn flags_are_read_as_go_reads_them() {
        let (f, outcome, err) = parsed(&["-data", "d", "--repair", "-mode=x=y", "-v=F", "rest", "-data", "late"]);
        assert_eq!((outcome, err.as_str()), (Ok(()), ""));
        assert_eq!(
            (f.get("data"), f.get("mode"), f.is_set("repair"), f.is_set("v")),
            (OsStr::new("d"), OsStr::new("x=y"), true, false)
        );
        assert_eq!(f.rest(), ["rest", "-data", "late"]);
        // "--" ends the flags, a lone "-" is an argument, and a value may begin with a dash.
        assert_eq!(parsed(&["-repair", "--", "-data", "d"]).0.rest(), ["-data", "d"]);
        assert_eq!(parsed(&["-", "-repair"]).0.rest(), ["-", "-repair"]);
        assert_eq!(parsed(&["-data", "-repair"]).0.get("data"), "-repair");
        // A boolean flag takes no value from the next argument.
        let (f, _, _) = parsed(&["-repair", "false"]);
        assert!(f.is_set("repair") && f.rest() == ["false"]);
        for (args, stopped, first) in [
            (&["-x"][..], Stopped::Failed, "flag provided but not defined: -x\n"),
            (&["-data"][..], Stopped::Failed, "flag needs an argument: -data\n"),
            (
                &["-repair=maybe"][..],
                Stopped::Failed,
                "invalid boolean value \"maybe\" for -repair: parse error\n",
            ),
            (&["---data"][..], Stopped::Failed, "bad flag syntax: ---data\n"),
            (&["-=d"][..], Stopped::Failed, "bad flag syntax: -=d\n"),
            (&["-h"][..], Stopped::Help, ""),
            (&["--help"][..], Stopped::Help, ""),
        ] {
            let (_, outcome, err) = parsed(args);
            assert_eq!((outcome, err), (Err(stopped), format!("{first}{USAGE}")), "{args:?}");
        }
    }

    /// Go reads a name byte by byte. A name that begins with a character of several bytes is a name that is not
    /// defined, with a value or without; it is not cut inside the character.
    #[test]
    fn a_name_that_begins_with_several_bytes_is_not_defined() {
        for (args, first) in [
            (&["-é"][..], "flag provided but not defined: -é\n"),
            (&["-é=1"][..], "flag provided but not defined: -é\n"),
            (&["--é"][..], "flag provided but not defined: -é\n"),
            (&["-€x=y", "-data", "d"][..], "flag provided but not defined: -€x\n"),
            (
                &["-repair=é"][..],
                "invalid boolean value \"é\" for -repair: parse error\n",
            ),
        ] {
            let (_, outcome, err) = parsed(args);
            assert_eq!(
                (outcome, err),
                (Err(Stopped::Failed), format!("{first}{USAGE}")),
                "{args:?}"
            );
        }
    }

    /// Bytes that are not UTF-8 stay as they were given: in a value, and in what is said about a name.
    #[test]
    fn an_argument_is_bytes() {
        let (f, outcome, err) = parsed_bytes(&[b"-data", b"x\xff", b"-mode=\xfe=\xff"]);
        assert_eq!((outcome, &err[..]), (Ok(()), &b""[..]));
        assert_eq!(f.get("data").as_bytes(), b"x\xff");
        assert_eq!(f.get("mode").as_bytes(), b"\xfe=\xff");
        assert_ne!(f.get("data"), OsStr::new("x\u{fffd}"));

        let (_, outcome, err) = parsed_bytes(&[b"-\xff=1"]);
        assert_eq!(outcome, Err(Stopped::Failed));
        assert_eq!(
            err,
            [b"flag provided but not defined: -\xff\n", USAGE.as_bytes()].concat()
        );
        let (_, outcome, err) = parsed_bytes(&[b"-repair=\xff"]);
        assert_eq!(outcome, Err(Stopped::Failed));
        let first = b"invalid boolean value \"\\xff\" for -repair: parse error\n";
        assert_eq!(err, [first, USAGE.as_bytes()].concat());
    }
}
