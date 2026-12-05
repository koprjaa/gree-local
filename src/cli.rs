// Project: gree-local
// File: src/cli.rs
// Description: Command line parsing that behaves like the original argparse parser.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

use crate::device::{FANS, MODES};
use crate::py;

const USAGE: &str = r#"usage: gree-ac [-h] [--temp TEMP] [--mode {auto,cool,dry,fan,heat}]
               [--fan {auto,low,mediumlow,medium,mediumhigh,high}] [--off]
               [--on] [--set VLASTNOST=HODNOTA] [--name NAME] [--ip IP]
               [--list] [--status] [--log] [--settime] [--rebind]
"#;

const HELP: &str = r#"usage: gree-ac [-h] [--temp TEMP] [--mode {auto,cool,dry,fan,heat}]
               [--fan {auto,low,mediumlow,medium,mediumhigh,high}] [--off]
               [--on] [--set VLASTNOST=HODNOTA] [--name NAME] [--ip IP]
               [--list] [--status] [--log] [--settime] [--rebind]

options:
  -h, --help            show this help message and exit
  --temp TEMP
  --mode {auto,cool,dry,fan,heat}
  --fan {auto,low,mediumlow,medium,mediumhigh,high}
  --off
  --on
  --set VLASTNOST=HODNOTA
  --name NAME
  --ip IP               unit IP; needed when it is on another subnet
                        stroj
  --list
  --status
  --log                 append a line to temperatures.csv
  --settime             sync the unit's clock
  --rebind              drop the cache and pair again
"#;

#[derive(Debug, Default, PartialEq)]
pub struct Args {
    pub temp: Option<i64>,
    pub mode: Option<String>,
    pub fan: Option<String>,
    pub off: bool,
    pub on: bool,
    pub set: Vec<String>,
    pub name: String,
    pub ip: Option<String>,
    pub list: bool,
    pub status: bool,
    pub log: bool,
    pub settime: bool,
    pub rebind: bool,
}

/// What the process should print and exit with when parsing does not yield arguments.
#[derive(Debug, PartialEq)]
pub struct Exit {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

fn error(msg: &str) -> Exit {
    Exit {
        code: 2,
        stdout: String::new(),
        stderr: format!("{USAGE}gree-ac: error: {msg}\n"),
    }
}

/// Option strings in registration order; the flag says whether a value follows.
const OPTIONS: &[(&str, bool)] = &[
    ("-h", false),
    ("--help", false),
    ("--temp", true),
    ("--mode", true),
    ("--fan", true),
    ("--off", false),
    ("--on", false),
    ("--set", true),
    ("--name", true),
    ("--ip", true),
    ("--list", false),
    ("--status", false),
    ("--log", false),
    ("--settime", false),
    ("--rebind", false),
];

/// One way argparse (CPython 3.12) reads an argument as an option:
/// the option, the option string it matched, and the `=`/attached value.
#[derive(Clone)]
struct Reading {
    option: Option<&'static str>,
    string: String,
    sep: Option<String>,
    explicit: Option<String>,
}

fn is_negative_number(arg: &str) -> bool {
    let Some(rest) = arg.strip_prefix('-') else {
        return false;
    };
    let all_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    match rest.split_once('.') {
        None => all_digits(rest),
        Some((int, frac)) => (int.is_empty() || all_digits(int)) && all_digits(frac),
    }
}

fn find(name: &str) -> Option<&'static str> {
    OPTIONS.iter().map(|(o, _)| *o).find(|o| *o == name)
}

fn partition(arg: &str) -> (&str, Option<String>, Option<String>) {
    match arg.split_once('=') {
        Some((p, e)) => (p, Some("=".into()), Some(e.to_string())),
        None => (arg, None, None),
    }
}

/// `_get_option_tuples`: abbreviations of long options, and `-hVALUE`.
fn option_readings(arg: &str) -> Vec<Reading> {
    let mut out = Vec::new();
    let (prefix, sep, explicit) = partition(arg);
    if arg.starts_with("--") {
        for (o, _) in OPTIONS {
            if o.starts_with(prefix) {
                out.push(Reading {
                    option: Some(o),
                    string: o.to_string(),
                    sep: sep.clone(),
                    explicit: explicit.clone(),
                });
            }
        }
    } else {
        let mut chars = arg.chars();
        let short: String = chars.by_ref().take(2).collect();
        let attached: String = chars.collect();
        for (o, _) in OPTIONS {
            if *o == short {
                out.push(Reading {
                    option: Some(o),
                    string: o.to_string(),
                    sep: Some(String::new()),
                    explicit: Some(attached.clone()),
                });
            } else if o.starts_with(prefix) {
                out.push(Reading {
                    option: Some(o),
                    string: o.to_string(),
                    sep: sep.clone(),
                    explicit: explicit.clone(),
                });
            }
        }
    }
    out
}

/// `_parse_optional`: None when the argument is a plain value.
fn classify(arg: &str) -> Option<Vec<Reading>> {
    if !arg.starts_with('-') {
        return None;
    }
    if let Some(name) = find(arg) {
        return Some(vec![Reading {
            option: Some(name),
            string: arg.into(),
            sep: None,
            explicit: None,
        }]);
    }
    if arg.chars().count() == 1 {
        return None;
    }
    if let Some((head, value)) = arg.split_once('=') {
        if let Some(name) = find(head) {
            return Some(vec![Reading {
                option: Some(name),
                string: head.into(),
                sep: Some("=".into()),
                explicit: Some(value.into()),
            }]);
        }
    }
    let readings = option_readings(arg);
    if !readings.is_empty() {
        return Some(readings);
    }
    if is_negative_number(arg) || arg.contains(' ') {
        return None;
    }
    Some(vec![Reading {
        option: None,
        string: arg.into(),
        sep: None,
        explicit: None,
    }])
}

fn action_name(option: &str) -> &str {
    if option == "-h" || option == "--help" {
        "-h/--help"
    } else {
        option
    }
}

/// Applies one option, converting its value like the argparse `type=`/`choices=`.
fn take_action(args: &mut Args, option: &str, value: Option<&str>) -> Result<(), Exit> {
    let value = value.unwrap_or_default();
    match option {
        "-h" | "--help" => return Err(help_exit()),
        "--off" => args.off = true,
        "--on" => args.on = true,
        "--list" => args.list = true,
        "--status" => args.status = true,
        "--log" => args.log = true,
        "--settime" => args.settime = true,
        "--rebind" => args.rebind = true,
        "--temp" => {
            args.temp = Some(py::int(value).ok_or_else(|| {
                error(&format!(
                    "argument --temp: invalid int value: {}",
                    py::repr(value)
                ))
            })?)
        }
        "--mode" => args.mode = Some(choice(option, value, MODES)?),
        "--fan" => args.fan = Some(choice(option, value, FANS)?),
        "--set" => args.set.push(value.into()),
        "--name" => args.name = value.into(),
        "--ip" => args.ip = Some(value.into()),
        _ => unreachable!("every option is handled"),
    }
    Ok(())
}

/// Follows CPython 3.12's `_parse_known_args` for a parser with only options.
pub fn parse(argv: &[String]) -> Result<Args, Exit> {
    let end = argv.iter().position(|a| a == "--").unwrap_or(argv.len());
    // Everything is classified first, but an ambiguous abbreviation is only
    // reported when its turn comes (an earlier error or -h wins).
    let readings: Vec<Option<Vec<Reading>>> = argv[..end].iter().map(|a| classify(a)).collect();
    let is_value = |i: usize| i < end && readings[i].is_none();
    let mut args = Args::default();
    let mut extras: Vec<String> = Vec::new();
    let mut i = 0;
    while i < end {
        let Some(options) = &readings[i] else {
            extras.push(argv[i].clone());
            i += 1;
            continue;
        };
        if options.len() > 1 {
            let names: Vec<&str> = options.iter().map(|r| r.string.as_str()).collect();
            return Err(error(&format!(
                "ambiguous option: {} could match {}",
                argv[i],
                names.join(", ")
            )));
        }
        let Reading {
            option,
            mut string,
            mut sep,
            mut explicit,
        } = options[0].clone();
        let Some(mut option) = option else {
            extras.push(argv[i].clone());
            i += 1;
            continue;
        };
        // (option, value) pairs applied once the whole argument is read, so
        // `-hx` still prints the help.
        let mut todo: Vec<(&str, Option<String>)> = Vec::new();
        let stop;
        loop {
            let takes_value = OPTIONS.iter().any(|(o, v)| *o == option && *v);
            if let Some(value) = explicit.clone() {
                if !takes_value && !string[1..].starts_with('-') && !value.is_empty() {
                    if sep.as_deref().is_some_and(|s| !s.is_empty()) || value.starts_with('-') {
                        return Err(error(&format!(
                            "argument {}: ignored explicit argument {}",
                            action_name(option),
                            py::repr(&value)
                        )));
                    }
                    todo.push((option, None));
                    let first = value.chars().next().unwrap_or('-');
                    let next = format!("{}{first}", &string[..1]);
                    if let Some(found) = find(&next) {
                        option = found;
                        string = next;
                        let rest = &value[first.len_utf8()..];
                        if rest.is_empty() {
                            sep = None;
                            explicit = None;
                        } else if let Some(more) = rest.strip_prefix('=') {
                            sep = Some("=".into());
                            explicit = Some(more.into());
                        } else {
                            sep = Some(String::new());
                            explicit = Some(rest.into());
                        }
                    } else {
                        extras.push(format!("{}{value}", &string[..1]));
                        stop = i + 1;
                        break;
                    }
                } else if takes_value {
                    todo.push((option, Some(value)));
                    stop = i + 1;
                    break;
                } else {
                    return Err(error(&format!(
                        "argument {}: ignored explicit argument {}",
                        action_name(option),
                        py::repr(&value)
                    )));
                }
            } else if takes_value {
                if !is_value(i + 1) {
                    return Err(error(&format!(
                        "argument {}: expected one argument",
                        action_name(option)
                    )));
                }
                todo.push((option, Some(argv[i + 1].clone())));
                stop = i + 2;
                break;
            } else {
                todo.push((option, None));
                stop = i + 1;
                break;
            }
        }
        for (option, value) in todo {
            take_action(&mut args, option, value.as_deref())?;
        }
        i = stop;
    }
    extras.extend(argv[i.min(argv.len())..].iter().cloned());
    if extras.is_empty() {
        Ok(args)
    } else {
        Err(error(&format!(
            "unrecognized arguments: {}",
            extras.join(" ")
        )))
    }
}

fn help_exit() -> Exit {
    Exit {
        code: 0,
        stdout: HELP.into(),
        stderr: String::new(),
    }
}

fn choice(name: &str, value: &str, names: &[&str]) -> Result<String, Exit> {
    let lower: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
    if lower.iter().any(|n| n == value) {
        return Ok(value.to_string());
    }
    Err(error(&format!(
        "argument {name}: invalid choice: {} (choose from {})",
        py::repr(value),
        lower.join(", ")
    )))
}
