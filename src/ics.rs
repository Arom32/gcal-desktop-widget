//! 아주 작은 iCalendar(.ics) 파서.
//! 구글 캘린더 비공개 iCal 주소가 내려주는 VEVENT만 다룬다:
//! DTSTART/DTEND(날짜, UTC, TZID, 시간대 없음), SUMMARY, LOCATION,
//! RRULE(반복), EXDATE(반복 제외), RECURRENCE-ID(반복 중 한 회만 수정), STATUS:CANCELLED.

use chrono::{DateTime, Duration, Local, NaiveDate, NaiveDateTime, TimeZone};
use rrule::{RRule, Tz, Unvalidated};
use std::collections::HashSet;

/// 화면에 표시할 일정 한 건(반복 일정이면 그중 한 회).
#[derive(Clone, Debug)]
pub struct Occurrence {
    pub start: DateTime<Local>,
    pub end: DateTime<Local>,
    pub all_day: bool,
    pub summary: String,
    pub location: String,
    pub description: String,
    /// 몇 번째 캘린더(설정의 주소 순서)에서 온 일정인지. 색 결정에 쓴다.
    pub source: usize,
}

impl Occurrence {
    /// [from, to) 구간과 겹치는지.
    pub fn overlaps(&self, from: DateTime<Local>, to: DateTime<Local>) -> bool {
        if self.end > self.start {
            self.start < to && self.end > from
        } else {
            // 길이 0인 일정(시작=종료)
            self.start >= from && self.start < to
        }
    }
}

/// 파싱만 끝낸 캘린더. 반복 전개는 [`Calendar::expand`]에서 기간을 받아 한다.
#[derive(Default)]
pub struct Calendar {
    /// 피드의 X-WR-CALNAME (구글 캘린더 이름)
    pub name: Option<String>,
    events: Vec<Event>,
}

#[derive(Clone, Copy, Debug)]
enum When {
    Date(NaiveDate),
    Utc(NaiveDateTime),
    Zoned(NaiveDateTime, chrono_tz::Tz),
    Floating(NaiveDateTime),
}

impl When {
    fn is_date(&self) -> bool {
        matches!(self, When::Date(_))
    }

    fn to_dt(self) -> Option<DateTime<Tz>> {
        match self {
            When::Date(d) => Tz::LOCAL.from_local_datetime(&d.and_hms_opt(0, 0, 0)?).earliest(),
            When::Utc(n) => Some(Tz::UTC.from_utc_datetime(&n)),
            When::Zoned(n, tz) => Tz::Tz(tz).from_local_datetime(&n).earliest(),
            When::Floating(n) => Tz::LOCAL.from_local_datetime(&n).earliest(),
        }
    }
}

#[derive(Default, Debug)]
struct Event {
    uid: String,
    summary: String,
    location: String,
    description: String,
    start: Option<When>,
    end: Option<When>,
    rrule: Option<String>,
    exdates: Vec<When>,
    recurrence_id: Option<When>,
    cancelled: bool,
}

struct Prop<'a> {
    name: String,
    params: Vec<(String, &'a str)>,
    value: &'a str,
}

impl Prop<'_> {
    fn param(&self, key: &str) -> Option<&str> {
        self.params.iter().find(|(k, _)| k == key).map(|(_, v)| *v)
    }
}

/// 75자에서 접힌 줄(다음 줄이 공백/탭으로 시작)을 다시 이어 붙인다.
fn unfold(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let line = raw.trim_end_matches('\r');
        if line.starts_with([' ', '\t']) {
            if let Some(last) = out.last_mut() {
                last.push_str(&line[1..]);
            }
        } else if !line.is_empty() {
            out.push(line.to_string());
        }
    }
    out
}

/// `NAME;PARAM=a;PARAM2="b":value` 형태의 한 줄을 나눈다.
fn parse_prop(line: &str) -> Option<Prop<'_>> {
    let mut in_quote = false;
    let mut colon = None;
    for (i, c) in line.char_indices() {
        match c {
            '"' => in_quote = !in_quote,
            ':' if !in_quote => {
                colon = Some(i);
                break;
            }
            _ => {}
        }
    }
    let colon = colon?;
    let (head, value) = (&line[..colon], &line[colon + 1..]);
    let mut parts = head.split(';');
    let name = parts.next()?.to_ascii_uppercase();
    let params = parts
        .filter_map(|p| {
            let (k, v) = p.split_once('=')?;
            Some((k.to_ascii_uppercase(), v.trim_matches('"')))
        })
        .collect();
    Some(Prop { name, params, value })
}

fn parse_when_value(v: &str, value_param: Option<&str>, tzid: Option<&str>) -> Option<When> {
    let v = v.trim();
    if value_param == Some("DATE") || v.len() == 8 {
        return NaiveDate::parse_from_str(v.get(..8)?, "%Y%m%d").ok().map(When::Date);
    }
    let (s, utc) = match v.strip_suffix('Z') {
        Some(s) => (s, true),
        None => (v, false),
    };
    let n = NaiveDateTime::parse_from_str(s, "%Y%m%dT%H%M%S").ok()?;
    if utc {
        return Some(When::Utc(n));
    }
    if let Some(tz) = tzid.and_then(|t| t.parse::<chrono_tz::Tz>().ok()) {
        return Some(When::Zoned(n, tz));
    }
    Some(When::Floating(n))
}

fn parse_when(p: &Prop) -> Option<When> {
    parse_when_value(p.value, p.param("VALUE"), p.param("TZID"))
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// 구글이 설명에 넣는 간단한 HTML(<br>, <a>, <b> 등)을 일반 텍스트로 바꾼다.
fn clean_description(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        let Some(j) = rest[i..].find('>') else {
            out.push_str(&rest[i..]);
            rest = "";
            break;
        };
        let tag = rest[i + 1..i + j].trim().to_ascii_lowercase();
        if tag.starts_with("br") || tag.starts_with("/p") || tag.starts_with("/li") || tag.starts_with("/div") {
            out.push('\n');
        } else if tag.starts_with("li") {
            out.push_str("• ");
        }
        rest = &rest[i + j + 1..];
    }
    out.push_str(rest);
    let out = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    // 연속된 빈 줄 정리
    let mut lines: Vec<&str> = Vec::new();
    for l in out.lines().map(str::trim_end) {
        if l.trim().is_empty() && lines.last().is_none_or(|p| p.trim().is_empty()) {
            continue;
        }
        lines.push(l);
    }
    lines.join("\n").trim().to_string()
}

pub fn parse(text: &str) -> Calendar {
    let mut events = Vec::new();
    let mut name = None;
    let mut cur: Option<Event> = None;
    // VEVENT 안에 VALARM 같은 하위 블록이 있으면 그 안의 속성은 무시한다.
    let mut depth_in_event = 0usize;

    for line in unfold(text) {
        let Some(p) = parse_prop(&line) else { continue };
        match (p.name.as_str(), p.value.trim()) {
            ("BEGIN", "VEVENT") => {
                cur = Some(Event::default());
                depth_in_event = 0;
                continue;
            }
            ("END", "VEVENT") => {
                if let Some(ev) = cur.take() {
                    if ev.start.is_some() {
                        events.push(ev);
                    }
                }
                continue;
            }
            ("BEGIN", _) if cur.is_some() => {
                depth_in_event += 1;
                continue;
            }
            ("END", _) if cur.is_some() => {
                depth_in_event = depth_in_event.saturating_sub(1);
                continue;
            }
            _ => {}
        }
        let Some(ev) = cur.as_mut() else {
            if p.name == "X-WR-CALNAME" && name.is_none() {
                name = Some(unescape(p.value));
            }
            continue;
        };
        if depth_in_event > 0 {
            continue;
        }
        match p.name.as_str() {
            "UID" => ev.uid = p.value.to_string(),
            "SUMMARY" => ev.summary = unescape(p.value),
            "LOCATION" => ev.location = unescape(p.value),
            "DESCRIPTION" => ev.description = clean_description(&unescape(p.value)),
            "DTSTART" => ev.start = parse_when(&p),
            "DTEND" => ev.end = parse_when(&p),
            "RRULE" => ev.rrule = Some(p.value.to_string()),
            "EXDATE" => ev.exdates.extend(
                p.value
                    .split(',')
                    .filter_map(|v| parse_when_value(v, p.param("VALUE"), p.param("TZID"))),
            ),
            "RECURRENCE-ID" => ev.recurrence_id = parse_when(&p),
            "STATUS" => ev.cancelled = p.value.eq_ignore_ascii_case("CANCELLED"),
            _ => {}
        }
    }
    Calendar { name, events }
}

/// RRULE의 UNTIL 값. 날짜만 있으면 그날 끝까지 포함한다.
fn parse_until(v: &str) -> Option<DateTime<Tz>> {
    match parse_when_value(v, None, None)? {
        When::Date(d) => Tz::LOCAL
            .from_local_datetime(&d.and_hms_opt(23, 59, 59)?)
            .earliest(),
        other => other.to_dt(),
    }
}

impl Calendar {
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// [from, to) 기간에 걸치는 일정을 반복까지 펼쳐 시작 시각 순으로 돌려준다.
    pub fn expand(&self, from: DateTime<Local>, to: DateTime<Local>) -> Vec<Occurrence> {
        // 반복 일정 중 개별 수정된 회차: (UID, 원래 시작 시각)
        let overridden: HashSet<(&str, i64)> = self
            .events
            .iter()
            .filter_map(|e| Some((e.uid.as_str(), e.recurrence_id?.to_dt()?.timestamp())))
            .collect();

        let mut out = Vec::new();
        for ev in &self.events {
            if ev.cancelled {
                continue;
            }
            let Some(start_w) = ev.start else { continue };
            let Some(start) = start_w.to_dt() else { continue };
            let all_day = start_w.is_date();
            let len = match ev.end.and_then(When::to_dt) {
                Some(end) if end >= start => end - start,
                _ if all_day => Duration::days(1),
                _ => Duration::zero(),
            };
            let mut push = |s: DateTime<Tz>| {
                let start = s.with_timezone(&Local);
                let occ = Occurrence {
                    start,
                    end: start + len,
                    all_day,
                    summary: if ev.summary.is_empty() { "(제목 없음)".into() } else { ev.summary.clone() },
                    location: ev.location.clone(),
                    description: ev.description.clone(),
                    source: 0,
                };
                if occ.overlaps(from, to) {
                    out.push(occ);
                }
            };

            match (&ev.rrule, ev.recurrence_id) {
                (Some(rule), None) => {
                    for s in expand_rule(rule, start, &ev.exdates, from - len, to) {
                        if !overridden.contains(&(ev.uid.as_str(), s.timestamp())) {
                            push(s);
                        }
                    }
                }
                _ => push(start),
            }
        }
        out.sort_by_key(|o| (o.start, !o.all_day));
        out
    }
}

fn expand_rule(
    rule: &str,
    dtstart: DateTime<Tz>,
    exdates: &[When],
    from: DateTime<Local>,
    to: DateTime<Local>,
) -> Vec<DateTime<Tz>> {
    // UNTIL은 rrule 크레이트가 DTSTART와 시간대가 다르면 거부하므로 직접 처리한다.
    let mut until = None;
    let rule_wo_until = rule
        .split(';')
        .filter(|kv| match kv.strip_prefix("UNTIL=") {
            Some(u) => {
                until = parse_until(u);
                false
            }
            None => true,
        })
        .collect::<Vec<_>>()
        .join(";");

    let Ok(parsed) = rule_wo_until.parse::<RRule<Unvalidated>>() else {
        return vec![dtstart];
    };
    let Ok(mut set) = parsed.build(dtstart) else {
        return vec![dtstart];
    };
    for ex in exdates {
        if let Some(d) = ex.to_dt() {
            set = set.exdate(d);
        }
    }
    let after = from.with_timezone(&Tz::LOCAL);
    let mut before = to.with_timezone(&Tz::LOCAL);
    if let Some(u) = until {
        before = before.min(u.with_timezone(&Tz::LOCAL));
    }
    if before < after {
        return Vec::new();
    }
    set.after(after).before(before).all(1000).dates
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "BEGIN:VCALENDAR\r
X-WR-CALNAME:내 캘린더\r
BEGIN:VEVENT\r
UID:weekly@x\r
DTSTART;TZID=Asia/Seoul:20261201T100000\r
DTEND;TZID=Asia/Seoul:20261201T110000\r
RRULE:FREQ=WEEKLY;UNTIL=20261231T000000Z\r
EXDATE;TZID=Asia/Seoul:20261215T100000\r
SUMMARY:주간 회의\\, 팀\r
BEGIN:VALARM\r
SUMMARY:알림이라 무시\r
END:VALARM\r
END:VEVENT\r
BEGIN:VEVENT\r
UID:weekly@x\r
RECURRENCE-ID;TZID=Asia/Seoul:20261208T100000\r
DTSTART;TZID=Asia/Seoul:20261208T140000\r
DTEND;TZID=Asia/Seoul:20261208T150000\r
SUMMARY:주간 회의(시간 변경)\r
END:VEVENT\r
BEGIN:VEVENT\r
UID:allday@x\r
DTSTART;VALUE=DATE:20261225\r
DTEND;VALUE=DATE:20261226\r
SUMMARY:크리스마스\r
DESCRIPTION:첫 줄<br>둘째 줄 &amp; <a href=\"https://x\">링크</a>\\n셋째\r
END:VEVENT\r
BEGIN:VEVENT\r
UID:utc@x\r
DTSTART:20261210T010000Z\r
DTEND:20261210T020000Z\r
SUMMARY:긴 제목이 접혀서\r
  이어지는 일정\r
END:VEVENT\r
END:VCALENDAR\r
";

    fn local(y: i32, m: u32, d: u32, h: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
    }

    #[test]
    fn parses_and_expands() {
        let cal = parse(SAMPLE);
        assert_eq!(cal.len(), 4);
        assert_eq!(cal.name.as_deref(), Some("내 캘린더"));
        let occ = cal.expand(local(2026, 12, 1, 0), local(2027, 1, 1, 0));
        let titles: Vec<_> = occ.iter().map(|o| o.summary.as_str()).collect();
        // 12/1, 12/8(변경본), 12/22, 12/29 회의 (12/15 제외), UTC 일정, 크리스마스
        assert_eq!(
            titles,
            [
                "주간 회의, 팀",
                "주간 회의(시간 변경)",
                "긴 제목이 접혀서 이어지는 일정",
                "주간 회의, 팀",
                "크리스마스",
                "주간 회의, 팀",
            ]
        );
        assert!(occ[4].all_day);
        assert_eq!(occ[4].description, "첫 줄\n둘째 줄 & 링크\n셋째");
        assert_eq!(occ[4].end - occ[4].start, Duration::days(1));
    }

    #[test]
    fn window_excludes_outside() {
        let cal = parse(SAMPLE);
        let occ = cal.expand(local(2027, 1, 1, 0), local(2027, 2, 1, 0));
        assert!(occ.is_empty(), "UNTIL 이후엔 반복되지 않아야 함: {occ:?}");
    }
}
