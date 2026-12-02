use std::io::{self, Write};
use std::time::SystemTime;

use chrono::{DateTime, Local, Timelike};
use indexmap::IndexMap;
use vrchat_osc::rosc::{OscMessage, OscTime, OscType};

pub fn timestamp(tag: OscTime) -> DateTime<chrono::Utc> {
    let seconds = i64::from(tag.seconds) - 2_208_988_800;
    let nanos = (u64::from(tag.fractional) * 1_000_000_000) >> 32;
    DateTime::from_timestamp(seconds, nanos as u32).unwrap()
}

pub fn record(
    message: &OscMessage,
    received: SystemTime,
    due: SystemTime,
    log: &mut impl Write,
) -> io::Result<()> {
    let time_format = "%Y-%m-%d %H:%M:%S,%3f";
    let now = DateTime::<Local>::from(received).format(time_format);
    let raw = args_text(&message.args, false);
    write!(log, "[{now}] {} {raw}", one_line(&message.addr))?;
    if due > received {
        write!(
            log,
            " [scheduled {}]",
            DateTime::<Local>::from(due).format(time_format)
        )?;
    }
    writeln!(log)
}

pub fn update_latest(message: OscMessage, latest: &mut IndexMap<String, String>) {
    latest.insert(message.addr, args_text(&message.args, true));
}

pub fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_control() {
            out.extend(ch.escape_default());
        } else {
            out.push(ch);
        }
    }
    out
}

fn float_text(mut value: f64, round: bool) -> String {
    if round {
        value = format!("{value:.8}").parse().unwrap();
    }
    // Debug preserves the decimal point for integral floats, as in the original log.
    let text = format!("{value:?}");
    if let Some((mantissa, exponent)) = text.split_once('e') {
        format!("{mantissa}e{:+03}", exponent.parse::<i32>().unwrap())
    } else {
        text.to_ascii_lowercase()
    }
}

// OSC arrays and blobs used Python's quoted representation in the original log.
fn quoted(text: &str, bytes: bool) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = if bytes {
        String::from("b")
    } else {
        String::new()
    };
    out.push(quote);
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch == quote => {
                out.push('\\');
                out.push(ch);
            }
            ch if ch.is_control() || (bytes && !ch.is_ascii()) => {
                out.push_str(&format!("\\x{:02x}", ch as u32))
            }
            ch => out.push(ch),
        }
    }
    out.push(quote);
    out
}

fn args_text(args: &[OscType], round: bool) -> String {
    match args {
        [only] => value_text(only, round),
        _ => format!("({})", list_text(args, round)),
    }
}

fn list_text(values: &[OscType], round: bool) -> String {
    values
        .iter()
        .map(|item| match item {
            OscType::String(s) => quoted(s, false),
            _ => value_text(item, round),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn value_text(value: &OscType, round: bool) -> String {
    match value {
        OscType::Int(v) => v.to_string(),
        OscType::Long(v) => v.to_string(),
        OscType::Float(v) => float_text(f64::from(*v), round),
        OscType::Double(v) => float_text(*v, round),
        OscType::String(v) => one_line(v),
        OscType::Char(v) => one_line(&v.to_string()),
        OscType::Bool(true) => "True".into(),
        OscType::Bool(false) => "False".into(),
        OscType::Nil => "None".into(),
        OscType::Inf => "inf".into(),
        OscType::Color(v) => u32::from_be_bytes([v.red, v.green, v.blue, v.alpha]).to_string(),
        OscType::Midi(v) => format!("({}, {}, {}, {})", v.port, v.status, v.data1, v.data2),
        OscType::Time(v) => {
            let utc = timestamp(*v);
            let fields = if utc.second() == 0 {
                "%Y, %-m, %-d, %-H, %-M"
            } else {
                "%Y, %-m, %-d, %-H, %-M, %-S"
            };
            format!(
                "(datetime.datetime({}), {})",
                utc.format(fields),
                v.fractional
            )
        }
        OscType::Blob(bytes) => {
            let text: String = bytes.iter().copied().map(char::from).collect();
            quoted(&text, true)
        }
        OscType::Array(array) => format!("[{}]", list_text(&array.content, round)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_strings_and_blobs_preserve_escapes() {
        let array = [
            OscType::String("a\nb".into()),
            OscType::String(r"a\nb".into()),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            value_text(&OscType::Array(array), false),
            r"['a\nb', 'a\\nb']"
        );
        assert_eq!(
            value_text(&OscType::Blob(vec![0, 255, b'\'']), false),
            "b\"\\x00\\xff'\""
        );
    }

    #[test]
    fn records_all_addresses_and_all_arguments_in_first_seen_order() {
        let mut latest = IndexMap::new();
        let mut log = Vec::new();
        for (name, args) in [
            ("/avatar/parameters/speed", vec![OscType::Float(0.1)]),
            (
                "/chatbox/input",
                vec![OscType::String("hello, world".into()), OscType::Bool(true)],
            ),
            (
                "/avatar/parameters/speed",
                vec![OscType::Float(0.2), OscType::Int(99)],
            ),
            ("/custom/empty", vec![]),
        ] {
            let message = OscMessage {
                addr: name.into(),
                args,
            };
            let now = SystemTime::now();
            record(&message, now, now, &mut log).unwrap();
            update_latest(message, &mut latest);
        }
        assert_eq!(
            latest.into_iter().collect::<Vec<_>>(),
            [
                ("/avatar/parameters/speed".into(), "(0.2, 99)".into()),
                ("/chatbox/input".into(), "('hello, world', True)".into()),
                ("/custom/empty".into(), "()".into()),
            ]
        );
        let log = String::from_utf8(log).unwrap();
        let values: Vec<_> = log
            .lines()
            .map(|line| line.split_once("] ").unwrap().1)
            .collect();
        assert_eq!(
            values,
            [
                "/avatar/parameters/speed 0.10000000149011612",
                "/chatbox/input ('hello, world', True)",
                "/avatar/parameters/speed (0.20000000298023224, 99)",
                "/custom/empty ()",
            ]
        );
    }
}
