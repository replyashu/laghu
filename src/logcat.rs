//! Parses `adb logcat -v threadtime`.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry { pub time: String, pub pid: u32, pub level: char, pub tag: String, pub msg: String }

pub const LEVELS: [(char, &str); 6] = [('V', "Verbose"), ('D', "Debug"), ('I', "Info"), ('W', "Warn"), ('E', "Error"), ('F', "Fatal")];
pub fn rank(l: char) -> usize { LEVELS.iter().position(|x| x.0 == l).unwrap_or(0) }

pub fn parse(line: &str) -> Option<Entry> {
    let mut rest = line;
    let mut word = || { rest = rest.trim_start(); let e = rest.find(' ').unwrap_or(rest.len()); let (w, r) = rest.split_at(e); rest = r; w };
    let (date, time) = (word(), word());
    if date.len() != 5 || !time.contains(':') { return None }
    let pid = word().parse().ok()?;
    word().parse::<u32>().ok()?;
    let level = word().chars().next()?;
    let (tag, msg) = rest.split_once(": ").or_else(|| rest.strip_suffix(':').map(|t| (t, "")))?;
    Some(Entry { time: time.into(), pid, level, tag: tag.trim().into(), msg: msg.into() })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn threadtime() {
        let e = parse("12-28 02:07:09.123  1234  5678 E AndroidRuntime: FATAL EXCEPTION: main").unwrap();
        assert_eq!((e.pid, e.level, e.tag.as_str(), e.msg.as_str()), (1234, 'E', "AndroidRuntime", "FATAL EXCEPTION: main"));
        assert_eq!(parse("12-28 02:07:09.123  1  5 D Tag     :   indented").unwrap().msg, "  indented");
        assert!(parse("--------- beginning of main").is_none());
        assert!(parse("").is_none());
    }
}
