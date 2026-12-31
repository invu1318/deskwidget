//! 뽀모도로 타이머의 단계 넘김과 알람. 위젯을 숨기면 위젯 페이지가 없어지므로 알람은 앱이 울린다.
//! 저장하는 종료 시각(`endAt`)은 시스템 시계 기준이라, 시계가 바뀐 만큼 함께 옮겨 남은 시간을 지킨다.

use crate::config::{Widget, WidgetKind};
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

/// 시스템 시계의 지금 시각(ms). 위젯 페이지의 `Date.now()`와 같다.
pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or_default()
}

/// 시스템 시계와 가동 시간의 차이(ms). 가동 시간은 절전 시간도 세지만 시계를 고쳐도 바뀌지 않으므로,
/// 이 값이 달라진 만큼이 시계가 고쳐진 양이다.
#[cfg(windows)]
pub fn clock_offset() -> i64 {
    now() - unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } as i64
}

#[cfg(not(windows))]
pub fn clock_offset() -> i64 {
    0
}

/// 실행 중인 타이머의 종료 시각.
pub fn end_at(w: &Widget) -> Option<i64> {
    if w.kind != WidgetKind::Timer || w.data["running"] != true {
        return None;
    }
    w.data["endAt"].as_f64().map(|end| end as i64)
}

/// 시계가 `delta`만큼 옮겨졌을 때 실행 중인 타이머의 종료 시각도 같이 옮긴다.
pub fn shift(widgets: &mut [Widget], delta: i64) {
    for w in widgets {
        if let Some(end) = end_at(w) {
            w.data["endAt"] = json!(end + delta);
        }
    }
}

fn length(w: &Widget, key: &str, default: f64) -> i64 {
    let minutes = w.options[key].as_f64().filter(|m| *m != 0.0).unwrap_or(default).max(1.0);
    (minutes * 60_000.0) as i64
}

fn count(data: &Value, key: &str) -> i64 {
    data[key].as_i64().unwrap_or(0)
}

fn loud(w: &Widget) -> bool {
    w.options["sound"].as_bool().unwrap_or(true)
}

/// 단계가 끝났으면 지금 진행 중이어야 할 단계로 넘기고, 알람을 울릴지 돌려준다.
/// 앱이 꺼져 있던 동안 여러 단계가 지났어도 한 번에 따라잡는다.
///
/// `turn`은 이번 실행(`run`)에서 끝난 단계 수, `rung`은 그중 알람을 끝낸 수다. `rung`은 앱만 고친다.
/// 이미 울린 단계가 다시 끝나면(늦게 도착한 저장) 소리 없이 넘긴다.
pub fn advance(w: &mut Widget, now: i64) -> Option<bool> {
    let late = now - end_at(w)?;
    if late < 0 {
        return None;
    }
    let focus = w.data["phase"] == "focus";
    let (focus_len, break_len) = (length(w, "focusMinutes", 25.0), length(w, "breakMinutes", 5.0));
    let next_len = if focus { break_len } else { focus_len };
    let cycle = focus_len + break_len;
    let mut turn = count(&w.data, "turn") + late / cycle * 2;
    let late = late % cycle;
    if late < next_len {
        turn += 1;
        w.data["phase"] = json!(if focus { "break" } else { "focus" });
        w.data["endAt"] = json!(now + next_len - late);
    } else {
        turn += 2;
        w.data["endAt"] = json!(now + cycle - late);
    }
    w.data["turn"] = json!(turn);
    let ring = turn > count(&w.data, "rung");
    if ring {
        w.data["rung"] = json!(turn);
    }
    Some(ring && loud(w))
}

/// 위젯 페이지가 보낸 내용으로 바꾸고, 알람을 울릴지 돌려준다.
/// 페이지와 앱은 단계가 끝난 것을 서로 조금 다른 때에 알아채므로, 어느 쪽이 먼저여도 단계마다 한 번만 울린다.
pub fn store(w: &mut Widget, mut data: Value, now: i64) -> bool {
    if w.kind != WidgetKind::Timer || !data.is_object() {
        w.data = data;
        return false;
    }
    let mut ring = advance(w, now) == Some(true);
    let same_run = count(&w.data, "run") == count(&data, "run");
    let mut rung = if same_run { count(&w.data, "rung") } else { 0 };
    let turn = count(&data, "turn");
    if turn > rung {
        rung = turn;
        ring |= loud(w);
    }
    data["rung"] = json!(rung);
    w.data = data;
    ring
}

/// 880Hz로 짧게 세 번 울리는 소리(16비트 모노 WAV).
fn chime() -> Vec<u8> {
    const RATE: u32 = 22_050;
    const VOLUME: f64 = 0.15;
    let samples = (f64::from(RATE) * 0.66) as u32;
    let size = samples * 2;
    let mut wav = Vec::with_capacity(44 + size as usize);
    wav.extend(b"RIFF");
    wav.extend((36 + size).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(RATE.to_le_bytes());
    wav.extend((RATE * 2).to_le_bytes());
    wav.extend(2u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(size.to_le_bytes());
    for i in 0..samples {
        let at = f64::from(i) / f64::from(RATE);
        let on = at % 0.25 < 0.15;
        let level = if on { (at * 880.0 * std::f64::consts::TAU).sin() * VOLUME } else { 0.0 };
        wav.extend(((level * f64::from(i16::MAX)) as i16).to_le_bytes());
    }
    wav
}

/// 알람을 울린다. 소리가 끝날 때까지만 도는 스레드에서 재생한다.
#[cfg(windows)]
pub fn ring() {
    use windows::core::PCWSTR;
    use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};

    std::thread::spawn(|| {
        let wav = chime();
        if !unsafe { PlaySoundW(PCWSTR(wav.as_ptr().cast()), None, SND_MEMORY | SND_SYNC | SND_NODEFAULT) }.as_bool() {
            eprintln!("타이머 알람을 재생하지 못했습니다.");
        }
    });
}

#[cfg(not(windows))]
pub fn ring() {}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: i64 = 60_000;

    fn timer(options: Value, data: Value) -> Widget {
        serde_json::from_value(json!({
            "id": "t", "name": "타이머", "kind": "timer", "source": "",
            "x": 0, "y": 0, "width": 300, "height": 200, "opacity": 1.0,
            "layer": "desktop", "locked": false, "clickThrough": false, "visible": false,
            "options": options, "data": data
        }))
        .unwrap()
    }

    /// 0.7.2가 저장한 모양 그대로.
    fn running(phase: &str, end: i64) -> Value {
        json!({
            "phase": phase, "running": true, "endAt": end, "left": 1_500_000,
            "configuredFocus": 1_500_000, "configuredBreak": 300_000
        })
    }

    #[test]
    fn a_clock_correction_keeps_the_remaining_time() {
        let now = 1_700_000_000_000;
        let mut widgets = [
            timer(Value::Null, running("focus", now + 25 * MINUTE)),
            timer(Value::Null, json!({ "phase": "focus", "running": false, "endAt": 0, "left": 5 })),
            timer(Value::Null, Value::Null),
        ];
        let paused = widgets[1].data.clone();
        shift(&mut widgets, -60 * MINUTE);
        assert_eq!(end_at(&widgets[0]).unwrap() - (now - 60 * MINUTE), 25 * MINUTE);
        assert_eq!(widgets[1].data, paused);
        assert_eq!(widgets[2].data, Value::Null);
    }

    #[test]
    fn a_finished_phase_moves_on_and_asks_for_the_sound() {
        let mut w = timer(Value::Null, running("focus", 1000));
        assert_eq!(advance(&mut w, 999), None);
        assert_eq!(advance(&mut w, 1000), Some(true));
        assert_eq!(w.data["phase"], "break");
        assert_eq!(end_at(&w), Some(1000 + 5 * MINUTE));
        assert_eq!(advance(&mut w, 1000), None);
        assert_eq!(w.data["configuredFocus"], 1_500_000);

        let mut muted = timer(json!({ "sound": false, "breakMinutes": 10 }), running("focus", 1000));
        assert_eq!(advance(&mut muted, 1000), Some(false));
        assert_eq!(end_at(&muted), Some(1000 + 10 * MINUTE));
    }

    #[test]
    fn phases_missed_while_asleep_or_closed_are_caught_up_at_once() {
        // 집중이 끝난 뒤 휴식(5분)과 집중(25분) 두 바퀴, 그리고 7분이 더 지났다: 두 번째 집중 2분째.
        let mut w = timer(Value::Null, running("focus", 0));
        let now = 2 * 30 * MINUTE + 7 * MINUTE;
        assert_eq!(advance(&mut w, now), Some(true));
        assert_eq!(w.data["phase"], "focus");
        assert_eq!(end_at(&w), Some(now + 23 * MINUTE));
    }

    #[test]
    fn stopped_timers_never_ring() {
        let mut w = timer(Value::Null, json!({ "phase": "focus", "running": false, "endAt": 5, "left": 5 }));
        assert_eq!(advance(&mut w, 1000), None);
    }

    #[test]
    fn a_save_captured_before_expiry_does_not_ring_again() {
        let mut w = timer(Value::Null, running("focus", 1000));
        let late = w.data.clone();
        assert_eq!(advance(&mut w, 1000), Some(true));
        // 페이지가 끝나기 직전에 보낸 저장이 알람보다 늦게 닿는다. 반올림으로 종료 시각이 조금 뒤일 수도 있다.
        for shift in [0, 12] {
            let mut late = late.clone();
            late["endAt"] = json!(1000 + shift);
            assert!(!store(&mut w, late, 1005));
            assert_eq!(advance(&mut w, 1000 + shift + 5), Some(false));
            assert_eq!(w.data["phase"], "break");
            assert_eq!(end_at(&w), Some(1000 + shift + 5 * MINUTE));
        }
        // 다음 단계가 끝나면 다시 울린다.
        assert_eq!(advance(&mut w, 1012 + 5 * MINUTE), Some(true));
    }

    #[test]
    fn a_late_pause_does_not_ring_again_when_resumed() {
        let mut w = timer(Value::Null, running("focus", 1000));
        let mut paused = w.data.clone();
        paused["running"] = json!(false);
        paused["left"] = json!(3);
        assert_eq!(advance(&mut w, 1000), Some(true));
        assert!(!store(&mut w, paused.clone(), 1005));
        let mut resumed = paused;
        resumed["running"] = json!(true);
        resumed["endAt"] = json!(9003);
        assert!(!store(&mut w, resumed, 9000));
        assert_eq!(advance(&mut w, 9003), Some(false));
    }

    #[test]
    fn an_expiry_the_page_saw_first_rings_once() {
        let mut w = timer(Value::Null, running("focus", 1000));
        let mut early = running("break", 1000 + 5 * MINUTE);
        early["turn"] = json!(1);
        assert!(store(&mut w, early.clone(), 995));
        assert!(!store(&mut w, early, 1001));
        assert_eq!(advance(&mut w, 1001), None);
    }

    #[test]
    fn a_new_run_rings_even_if_the_last_one_already_did() {
        let mut w = timer(Value::Null, running("focus", 1000));
        assert_eq!(advance(&mut w, 1000), Some(true));
        let mut again = running("focus", 5000);
        again["run"] = json!(1);
        assert!(!store(&mut w, again, 2000));
        assert_eq!(advance(&mut w, 5000), Some(true));
    }

    #[test]
    fn other_widgets_store_their_data_unchanged() {
        let mut w = timer(Value::Null, Value::Null);
        w.kind = WidgetKind::Todo;
        let data = json!({ "items": [] });
        assert!(!store(&mut w, data.clone(), 0));
        assert_eq!(w.data, data);
    }

    #[test]
    fn the_chime_is_a_complete_wav() {
        let wav = chime();
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize, wav.len() - 8);
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize, wav.len() - 44);
        assert!(wav[44..].iter().any(|b| *b != 0));
    }
}
