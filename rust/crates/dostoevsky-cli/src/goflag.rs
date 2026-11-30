//! Command-line flags as Go's `flag` package reads them, for the tools that mirror Go's: one or two dashes before a
//! name, a value after `=` or in the next argument, a boolean flag that takes a value only after `=`, and parsing
//! that stops at the first argument that is not a flag or at `--`. The messages and the usage text are Go's.

use std::io::Write;

enum Kind {
    Bool,
    Text,
}

struct Flag {
    name: &'static str,
    usage: &'static str,
    kind: Kind,
    default: String,
    value: String,
}

/// Go's `flag.FlagSet`.
pub struct FlagSet {
    /// What the usage text calls the program.
    name: String,
    flags: Vec<Flag>,
    rest: Vec<String>,
}

/// Why parsing stopped. The message and the usage text have been written already.
#[derive(Debug, PartialEq, Eq)]
pub enum Stopped {
    /// `-h` or `-help` was given and is not a flag of the set. Go's `flag.ErrHelp`.
    Help,
    Failed,
}

impl FlagSet {
    pub fn new(name: &str) -> FlagSet {
        FlagSet {
            name: name.to_string(),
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

    pub fn get(&self, name: &str) -> &str {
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
    pub fn rest(&self) -> &[String] {
        &self.rest
    }

    /// Go's default usage: the heading and every flag in the order of the names.
    fn usage(&self, err: &mut dyn Write) {
        let _ = writeln!(err, "Usage of {}:", self.name);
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
            let _ = writeln!(err, "{line}");
        }
    }

    fn fail(&self, err: &mut dyn Write, message: String) -> Stopped {
        let _ = writeln!(err, "{message}");
        self.usage(err);
        Stopped::Failed
    }

    /// Go's `FlagSet.Parse` with `ContinueOnError`.
    pub fn parse(&mut self, args: &[String], err: &mut dyn Write) -> Result<(), Stopped> {
        let mut at = 0;
        while at < args.len() {
            let s = &args[at];
            if s.len() < 2 || !s.starts_with('-') {
                break;
            }
            let mut dashes = 1;
            if s.as_bytes()[1] == b'-' {
                dashes = 2;
                if s.len() == 2 {
                    at += 1; // "--" ends the flags
                    break;
                }
            }
            let name = &s[dashes..];
            if name.is_empty() || name.starts_with('-') || name.starts_with('=') {
                return Err(self.fail(err, format!("bad flag syntax: {s}")));
            }
            at += 1;
            // An "=" after the first character of the name begins the value.
            let (name, given) = match name[1..].find('=') {
                Some(i) => (&name[..i + 1], Some(name[i + 2..].to_string())),
                None => (name, None),
            };
            let Some(index) = self.flags.iter().position(|f| f.name == name) else {
                if name == "help" || name == "h" {
                    self.usage(err);
                    return Err(Stopped::Help);
                }
                return Err(self.fail(err, format!("flag provided but not defined: -{name}")));
            };
            let value = match (&self.flags[index].kind, given) {
                (Kind::Bool, None) => "true".to_string(),
                (Kind::Bool, Some(v)) => match v.as_str() {
                    "1" | "t" | "T" | "TRUE" | "true" | "True" => "true".to_string(),
                    "0" | "f" | "F" | "FALSE" | "false" | "False" => "false".to_string(),
                    _ => {
                        let message = format!("invalid boolean value {} for -{name}: parse error", go_quote(&v));
                        return Err(self.fail(err, message));
                    }
                },
                (Kind::Text, Some(v)) => v,
                (Kind::Text, None) if at < args.len() => {
                    at += 1;
                    args[at - 1].clone()
                }
                (Kind::Text, None) => return Err(self.fail(err, format!("flag needs an argument: -{name}"))),
            };
            self.flags[index].value = value;
        }
        self.rest = args[at..].to_vec();
        Ok(())
    }
}

/// Go's `%q` of a string.
fn go_quote(s: &str) -> String {
    dostoevsky_format::goquote::quote(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set() -> FlagSet {
        let mut f = FlagSet::new("tool");
        f.text("data", "", "the directory");
        f.text("mode", "verify", "what to do");
        f.bool("repair", "repair it");
        f.bool("v", "say more");
        f
    }

    fn parsed(args: &[&str]) -> (FlagSet, Result<(), Stopped>, String) {
        let mut f = set();
        let mut err = Vec::new();
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let outcome = f.parse(&args, &mut err);
        (f, outcome, String::from_utf8(err).unwrap())
    }

    #[test]
    fn flags_are_read_as_go_reads_them() {
        let (f, outcome, err) = parsed(&["-data", "d", "--repair", "-mode=x=y", "-v=F", "rest", "-data", "late"]);
        assert_eq!((outcome, err.as_str()), (Ok(()), ""));
        assert_eq!(
            (f.get("data"), f.get("mode"), f.is_set("repair"), f.is_set("v")),
            ("d", "x=y", true, false)
        );
        assert_eq!(f.rest(), ["rest", "-data", "late"]);
        // "--" ends the flags, a lone "-" is an argument, and a value may begin with a dash.
        assert_eq!(parsed(&["-repair", "--", "-data", "d"]).0.rest(), ["-data", "d"]);
        assert_eq!(parsed(&["-", "-repair"]).0.rest(), ["-", "-repair"]);
        assert_eq!(parsed(&["-data", "-repair"]).0.get("data"), "-repair");
        // A boolean flag takes no value from the next argument.
        let (f, _, _) = parsed(&["-repair", "false"]);
        assert!(f.is_set("repair") && f.rest() == ["false"]);
        let usage = "Usage of tool:\n  -data string\n    \tthe directory\n  -mode string\n    \twhat to do (default \"verify\")\n  -repair\n    \trepair it\n  -v\tsay more\n";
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
            assert_eq!((outcome, err), (Err(stopped), format!("{first}{usage}")), "{args:?}");
        }
    }
}
