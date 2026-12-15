use super::*;

fn calendar() -> Calendar {
    Calendar { remote_id: "primary".into(), name: "Fixture calendar".into(), color: None, shown: true, writable: true }
}
fn event(id: &str, start: &str, end: &str, all_day: bool) -> Event {
    let stamp = |s: &str| mail_parser::DateTime::parse_rfc3339(&if all_day { format!("{s}T00:00:00Z") } else { s.into() }).unwrap().to_timestamp();
    Event { remote_id: id.into(), title: id.into(), start: start.into(), end: end.into(), start_utc: stamp(start), end_utc: stamp(end), all_day, location: None, join_url: None, html_link: None, guests: vec![], guests_omitted: false }
}
fn setup() -> (tempfile::TempDir, Store, Account) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("calendar.db")).unwrap();
    let (imap, smtp) = crate::presets::servers("fixture@gmail.com").unwrap();
    let account = Account::new("fixture@gmail.com".into(), imap, smtp).unwrap();
    store.save_account(&account).unwrap();
    (dir, store, account)
}

#[test]
fn calendar_migrates_v9_without_changing_mail_or_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v9.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    for schema in [include_str!("../schema_v1.sql"), include_str!("../schema_v2.sql"), include_str!("../schema_v3.sql"),
        include_str!("../schema_v4.sql"), include_str!("../schema_v5.sql"), include_str!("../schema_v6.sql"),
        include_str!("../schema_v7.sql"), include_str!("../schema_v8.sql"), include_str!("../schema_v9.sql")] {
        db.execute_batch(schema).unwrap();
    }
    let store = Store { db };
    let (imap, smtp) = crate::presets::servers("fixture@gmail.com").unwrap();
    let account = Account::new("fixture@gmail.com".into(), imap, smtp).unwrap();
    store.insert_pre_v28_account(&account).unwrap();
    let list = store.default_task_list().unwrap();
    store.db.execute("INSERT INTO tasks(list,title,updated,created,dirty) VALUES(?1,'Keep local task',42,42,1)", [list]).unwrap();
    let task = store.tasks(list, false).unwrap().remove(0);
    drop(store);
    let store = Store::open(path).unwrap();
    assert_eq!(store.accounts().unwrap(), [account.clone()]);
    assert_eq!(store.tasks(list, false).unwrap(), [task]);
    assert_eq!(store.account_scopes(&account.id).unwrap(), "");
    store.set_account_scopes(&account.id, crate::oauth::GOOGLE_CALENDAR_SCOPES).unwrap();
    store.save_account(&account).unwrap();
    assert!(crate::oauth::calendar_allowed(&store.account_scopes(&account.id).unwrap()));
    assert_eq!(store.db.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0)).unwrap(), 28);
}

#[test]
fn today_overlaps_local_day_and_keeps_all_day_dates_across_offsets() {
    let (_dir, store, account) = setup();
    let events = vec![
        event("all-day", "2026-11-09", "2026-11-10", true),
        event("multi-day", "2026-11-08", "2026-11-11", true),
        event("ended", "2026-11-08", "2026-11-09", true),
        event("overnight", "2026-11-08T20:00:00Z", "2026-11-10T01:00:00Z", false),
        event("meeting", "2026-11-09T12:00:00Z", "2026-11-09T13:00:00Z", false),
    ];
    store.replace_calendar_window(&account.id, i64::MIN, i64::MAX, &[(calendar(), events)]).unwrap();
    let midnight = mail_parser::DateTime::parse_rfc3339("2026-11-09T00:00:00Z").unwrap().to_timestamp();
    for offset in [-11 * 3600, 0, 14 * 3600] {
        let rows = store.today_events("2026-11-09", midnight - offset, midnight - offset + 86400).unwrap();
        let ids: Vec<_> = rows.iter().map(|e| e.event.remote_id.as_str()).collect();
        assert!(ids.contains(&"all-day") && ids.contains(&"multi-day") && ids.contains(&"overnight"));
        assert!(!ids.contains(&"ended"));
    }
}

#[test]
fn window_replacement_rolls_back_and_account_removal_keeps_local_tasks() {
    let (_dir, store, account) = setup();
    let task = store.add_task(store.default_task_list().unwrap(), "Local", "", None).unwrap();
    let event = event("kept", "2026-11-09", "2026-11-10", true);
    store.replace_calendar_window(&account.id, i64::MIN, i64::MAX, &[(calendar(), vec![event.clone()])]).unwrap();
    let mut invalid = event.clone();
    invalid.end_utc = invalid.start_utc;
    assert!(store.replace_calendar_window(&account.id, i64::MIN, i64::MAX, &[(calendar(), vec![invalid])]).is_err());
    assert_eq!(store.today_events("2026-11-09", 0, 1).unwrap()[0].event, event);
    store.replace_calendar_window(&account.id, i64::MIN, i64::MAX, &[(calendar(), vec![])]).unwrap();
    assert!(store.today_events("2026-11-09", 0, 1).unwrap().is_empty());
    store.replace_calendar_window(&account.id, i64::MIN, i64::MAX, &[(calendar(), vec![event])]).unwrap();
    store.delete_account(&account.id).unwrap();
    assert!(store.today_events("2026-11-09", 0, 1).unwrap().is_empty());
    assert_eq!(store.tasks(task.list, false).unwrap(), [task]);
}

#[test]
fn replacement_preserves_other_windows_calendars_and_accounts() {
    let (_dir, store, account) = setup();
    let old = event("old", "2026-11-01", "2026-11-02", true);
    let current = event("current", "2026-11-09", "2026-11-10", true);
    let future = event("future", "2026-12-01", "2026-12-02", true);
    let mut other = calendar();
    other.remote_id = "other".into();
    store.replace_calendar_window(&account.id, i64::MIN, i64::MAX, &[(calendar(), vec![old.clone(), current.clone(), future.clone()]), (other, vec![current.clone()])]).unwrap();
    let calendar_id: i64 = store.db.query_row("SELECT id FROM calendars WHERE account=?1 AND remote_id='primary'", [&account.id], |r| r.get(0)).unwrap();
    let mut other_account = account.clone();
    other_account.id = "other-account".into();
    store.save_account(&other_account).unwrap();
    store.replace_calendar_window(&other_account.id, i64::MIN, i64::MAX, &[(calendar(), vec![current.clone()])]).unwrap();
    store.replace_calendar_window(&account.id, current.start_utc, current.end_utc, &[(calendar(), vec![])]).unwrap();
    assert_eq!(store.today_events("2026-11-01", 0, 1).unwrap().len(), 1);
    assert_eq!(store.today_events("2026-12-01", 0, 1).unwrap().len(), 1);
    let today = store.today_events("2026-11-09", 0, 1).unwrap();
    assert_eq!(today.len(), 1);
    assert_eq!(today[0].account, other_account.id);
    assert_eq!(store.db.query_row("SELECT count(*) FROM events", [], |r| r.get::<_, i64>(0)).unwrap(), 4);
    assert_eq!(store.db.query_row("SELECT id FROM calendars WHERE account=?1 AND remote_id='primary'", [&account.id], |r| r.get::<_, i64>(0)).unwrap(), calendar_id);
}

#[test]
fn replacement_uses_overlap_bounds_and_upserts_moved_events() {
    let (_dir, store, account) = setup();
    let before = event("before", "2026-11-08T23:00:00Z", "2026-11-09T00:00:00Z", false);
    let after = event("after", "2026-11-10T00:00:00Z", "2026-11-10T01:00:00Z", false);
    let overlap = event("overlap", "2026-11-08T23:00:00Z", "2026-11-10T01:00:00Z", false);
    let mut moved = event("moved", "2026-11-01T12:00:00Z", "2026-11-01T13:00:00Z", false);
    store.replace_calendar_window(&account.id, i64::MIN, i64::MAX, &[(calendar(), vec![before.clone(), after.clone(), overlap, moved.clone()])]).unwrap();
    moved.start = "2026-11-09T12:00:00Z".into();
    moved.end = "2026-11-09T13:00:00Z".into();
    moved.start_utc = before.end_utc + 12 * 3600;
    moved.end_utc = moved.start_utc + 3600;
    let mut renamed = calendar();
    renamed.name = "Renamed".into();
    for _ in 0..2 {
        store.replace_calendar_window(&account.id, before.end_utc, after.start_utc, &[(renamed.clone(), vec![moved.clone()])]).unwrap();
        let rows = store.today_events("2026-11-09", before.end_utc, after.start_utc).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].event, moved);
        assert_eq!(rows[0].calendar, "Renamed");
        assert_eq!(store.db.query_row("SELECT count(*) FROM events", [], |r| r.get::<_, i64>(0)).unwrap(), 3);
    }
    assert!(store.replace_calendar_window(&account.id, 1, 1, &[(calendar(), vec![])]).is_err());
    assert_eq!(store.db.query_row("SELECT count(*) FROM events", [], |r| r.get::<_, i64>(0)).unwrap(), 3);
}

#[test]
fn v10_upgrade_keeps_cached_events_and_roundtrips_optional_html_link() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("calendar.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    for schema in [include_str!("../schema_v1.sql"), include_str!("../schema_v2.sql"), include_str!("../schema_v3.sql"), include_str!("../schema_v4.sql"), include_str!("../schema_v5.sql"), include_str!("../schema_v6.sql"), include_str!("../schema_v7.sql"), include_str!("../schema_v8.sql"), include_str!("../schema_v9.sql"), include_str!("../schema_v10.sql")] { db.execute_batch(schema).unwrap(); }
    db.execute_batch("INSERT INTO accounts(id,display_name,email,imap_host,imap_port,imap_security,imap_username,smtp_host,smtp_port,smtp_security,smtp_username)
        VALUES('fixture','Fixture','fixture@example.test','localhost',993,'tls','fixture','localhost',465,'tls','fixture');
        INSERT INTO calendars(id,account,remote_id,name,writable) VALUES(1,'fixture','primary','Fixture',1);
        INSERT INTO events(calendar,remote_id,title,start,end,start_utc,end_utc,all_day) VALUES(1,'old','Kept','2026-11-09','2026-11-10',1,2,1);").unwrap();
    drop(db);
    let store = Store::open(&path).unwrap();
    let cached = store.today_events("2026-11-09", 0, 1).unwrap();
    assert_eq!(cached[0].event.title, "Kept");
    assert!(cached[0].event.html_link.is_none());
    let (imap, smtp) = crate::presets::servers("fixture@gmail.com").unwrap();
    let account = Account::new("fixture@gmail.com".into(), imap, smtp).unwrap();
    store.save_account(&account).unwrap();
    let mut linked = event("linked", "2026-11-09", "2026-11-10", true);
    linked.html_link = Some("https://www.google.com/calendar/event?eid=fixture".into());
    store.replace_calendar_window(&account.id, i64::MIN, i64::MAX, &[(calendar(), vec![linked.clone()])]).unwrap();
    drop(store);
    let store = Store::open(path).unwrap();
    assert!(store.today_events("2026-11-09", 0, 1).unwrap().iter().any(|e| e.event == linked));
}

#[test]
fn successful_fetch_bounds_persist_per_account_and_rollback_with_events() {
    let (dir, store, account) = setup();
    let mut other = account.clone();
    other.id = "other".into();
    store.save_account(&other).unwrap();
    assert_eq!(store.calendar_window(&account.id).unwrap(), None);
    store.replace_calendar_window(&account.id, 100, 200, &[]).unwrap();
    store.replace_calendar_window(&other.id, 300, 400, &[]).unwrap();
    let mut invalid = event("invalid", "2026-11-09", "2026-11-10", true);
    invalid.end_utc = invalid.start_utc;
    assert!(store.replace_calendar_window(&account.id, 500, 600, &[(calendar(), vec![invalid])]).is_err());
    assert!(store.replace_calendar_window(&account.id, 600, 500, &[]).is_err());
    drop(store);
    let store = Store::open(dir.path().join("calendar.db")).unwrap();
    assert_eq!(store.calendar_window(&account.id).unwrap(), Some((100, 200)));
    assert_eq!(store.calendar_window(&other.id).unwrap(), Some((300, 400)));
    store.replace_calendar_window(&account.id, 500, 600, &[]).unwrap();
    assert_eq!(store.calendar_window(&account.id).unwrap(), Some((500, 600)), "a gap between fetches is not covered");
    store.delete_account(&account.id).unwrap();
    assert_eq!(store.calendar_window(&account.id).unwrap(), None);
    assert_eq!(store.calendar_window(&other.id).unwrap(), Some((300, 400)));
}

#[test]
fn v11_cache_upgrade_preserves_events_without_inventing_coverage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("calendar.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    for schema in [include_str!("../schema_v1.sql"), include_str!("../schema_v2.sql"), include_str!("../schema_v3.sql"),
        include_str!("../schema_v4.sql"), include_str!("../schema_v5.sql"), include_str!("../schema_v6.sql"),
        include_str!("../schema_v7.sql"), include_str!("../schema_v8.sql"), include_str!("../schema_v9.sql"),
        include_str!("../schema_v10.sql"), include_str!("../schema_v11.sql")] { db.execute_batch(schema).unwrap(); }
    db.execute_batch("INSERT INTO accounts(id,display_name,email,imap_host,imap_port,imap_security,imap_username,smtp_host,smtp_port,smtp_security,smtp_username,scopes)
        VALUES('fixture','Fixture','fixture@example.test','localhost',993,'tls','fixture','localhost',465,'tls','fixture','https://www.googleapis.com/auth/calendar');
        INSERT INTO calendars(id,account,remote_id,name,writable) VALUES(1,'fixture','primary','Fixture',1);
        INSERT INTO events(calendar,remote_id,title,start,end,start_utc,end_utc,all_day)
        VALUES(1,'cached','Kept','2026-11-09','2026-11-10',1,2,1);").unwrap();
    drop(db);
    let store = Store::open(path).unwrap();
    assert_eq!(store.calendar_window("fixture").unwrap(), None);
    let cached = store.today_events("2026-11-09", 0, 1).unwrap();
    assert_eq!(cached.len(), 1);
    assert_eq!(cached[0].event.title, "Kept");
    assert!(cached[0].event.html_link.is_none());
    assert!(crate::oauth::calendar_allowed(&store.account_scopes("fixture").unwrap()));
    assert_eq!(store.db.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0)).unwrap(), 28);
}

#[test]
fn event_deletion_is_scoped_to_account_and_calendar_and_preserves_coverage() {
    let (_dir, store, account) = setup();
    let mut other = account.clone();
    other.id = "other-account".into();
    store.save_account(&other).unwrap();
    let event = event("same-id", "2027-05-09", "2027-05-10", true);
    let mut second = calendar();
    second.remote_id = "second".into();
    store.replace_calendar_window(&account.id, 1, 2, &[(calendar(), vec![event.clone()]), (second, vec![event.clone()])]).unwrap();
    store.replace_calendar_window(&other.id, 1, 2, &[(calendar(), vec![event])]).unwrap();
    for _ in 0..2 { store.delete_calendar_event(&account.id, "primary", "same-id").unwrap(); }
    let rows = store.today_events("2027-05-09", 0, 1).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|e| e.account == account.id && e.calendar_id == "second"));
    assert!(rows.iter().any(|e| e.account == other.id && e.calendar_id == "primary"));
    assert_eq!(store.calendar_window(&account.id).unwrap(), Some((1, 2)));
    assert_eq!(store.calendar_window(&other.id).unwrap(), Some((1, 2)));
}

#[test]
fn cut_guest_lists_survive_the_cache() {
    let (_dir, store, account) = setup();
    let mut cut = event("cut", "2026-11-09T09:00:00Z", "2026-11-09T10:00:00Z", false);
    cut.guests_omitted = true;
    store.replace_calendar_window(&account.id, i64::MIN, i64::MAX, &[(calendar(), vec![cut])]).unwrap();
    let rows = store.today_events("2026-11-09", 0, i64::MAX).unwrap();
    assert!(rows[0].event.guests_omitted && rows[0].event.guests.is_empty());
}

#[test]
fn guest_recipients_leave_out_the_own_address_and_non_attending_organizers() {
    let guest = |email: &str, reply: &str, organizer| Guest { email: email.into(), name: None, reply: reply.into(), organizer };
    let guests = [guest("You@Home.example", "accepted", true), guest("mia@family.example", "declined", false),
        guest("not an address", "accepted", false), guest("group@calendar.example", "", true), guest("sam@work.example", "needsAction", false)];
    // The own address matches without case; an organizer with no reply is a group calendar, not a guest.
    assert_eq!(guest_recipients(&guests, Some("you@home.example")), ["mia@family.example", "sam@work.example"]);
    assert_eq!(guest_recipients(&guests, None), ["You@Home.example", "mia@family.example", "sam@work.example"]);
    // With only the own address left there is no one to write to.
    assert!(guest_recipients(&guests[..1], Some("you@home.example")).is_empty());
    assert!(guest_recipients(&[], None).is_empty());
}

#[test]
fn next_check_skips_past_and_busy_times() {
    use chrono::TimeZone;
    // A zone east of UTC, so a mix-up between UTC and local time moves every event by two hours.
    let zone = chrono::FixedOffset::east_opt(2 * 3600).unwrap();
    let at = |d, h, m| zone.with_ymd_and_hms(2026, 11, d, h, m, 0).unwrap();
    let event = |start: chrono::DateTime<chrono::FixedOffset>, end: chrono::DateTime<chrono::FixedOffset>, all_day| Event {
        remote_id: String::new(), title: String::new(), start: String::new(), end: String::new(),
        start_utc: start.timestamp(), end_utc: end.timestamp(), all_day, location: None, join_url: None, html_link: None, guests: vec![], guests_omitted: false,
    };
    let time = |h| chrono::NaiveTime::from_hms_opt(h, 0, 0);
    // No events: the next time later than now.
    assert_eq!(next_check(&at(19, 7, 30), []), time(9));
    assert_eq!(next_check(&at(19, 9, 0), []), time(13));
    assert_eq!(next_check(&at(19, 14, 0), []), time(16));
    // 13:00 falls inside a meeting; a meeting that ends at 16:00 leaves 16:00 free.
    assert_eq!(next_check(&at(19, 10, 0), &[event(at(19, 12, 30), at(19, 13, 30), false)]), time(16));
    assert_eq!(next_check(&at(19, 10, 0), &[event(at(19, 12, 30), at(19, 13, 30), false), event(at(19, 15, 0), at(19, 16, 0), false)]), time(16));
    assert_eq!(next_check(&at(19, 14, 0), &[event(at(19, 16, 0), at(19, 17, 0), false)]), None);
    // An all-day event blocks nothing; a meeting from last night blocks 09:00.
    assert_eq!(next_check(&at(19, 8, 0), &[event(at(19, 0, 0), at(20, 0, 0), true), event(at(18, 23, 0), at(19, 9, 30), false)]), time(13));
    // After the last time.
    assert_eq!(next_check(&at(19, 16, 0), []), None);
    assert_eq!(next_check(&at(19, 23, 0), []), None);
}

/// UTC+2 until 06:30 UTC on 19 Nov 2026, then UTC+3: local 08:30 to 09:30 does not exist that day.
#[derive(Clone, Copy, Debug)]
struct Jump;
impl chrono::TimeZone for Jump {
    type Offset = chrono::FixedOffset;
    fn from_offset(_: &chrono::FixedOffset) -> Self { Jump }
    fn offset_from_local_date(&self, _: &chrono::NaiveDate) -> chrono::LocalResult<chrono::FixedOffset> { chrono::LocalResult::None }
    fn offset_from_local_datetime(&self, local: &chrono::NaiveDateTime) -> chrono::LocalResult<chrono::FixedOffset> {
        let day = chrono::NaiveDate::from_ymd_opt(2026, 11, 19).unwrap();
        if *local < day.and_hms_opt(8, 30, 0).unwrap() { chrono::LocalResult::Single(Self::offset(2)) }
        else if *local >= day.and_hms_opt(9, 30, 0).unwrap() { chrono::LocalResult::Single(Self::offset(3)) }
        else { chrono::LocalResult::None }
    }
    fn offset_from_utc_date(&self, _: &chrono::NaiveDate) -> chrono::FixedOffset { Self::offset(2) }
    fn offset_from_utc_datetime(&self, utc: &chrono::NaiveDateTime) -> chrono::FixedOffset {
        Self::offset(if *utc < chrono::NaiveDate::from_ymd_opt(2026, 11, 19).unwrap().and_hms_opt(6, 30, 0).unwrap() { 2 } else { 3 })
    }
}
impl Jump {
    fn offset(hours: i32) -> chrono::FixedOffset { chrono::FixedOffset::east_opt(hours * 3600).unwrap() }
}

#[test]
fn next_check_skips_a_time_a_clock_change_leaves_out() {
    use chrono::TimeZone;
    let at = |h, m| Jump.with_ymd_and_hms(2026, 11, 19, h, m, 0).single().unwrap();
    let time = |h| chrono::NaiveTime::from_hms_opt(h, 0, 0);
    // 09:00 never happens that day, so 08:00 waits for 13:00, not for the hour after the jump.
    assert_eq!(next_check(&at(8, 0), []), time(13));
    // Busy times compare as instants: a meeting across the jump still blocks 13:00 only when it covers it.
    let meeting = Event { remote_id: String::new(), title: String::new(), start: String::new(), end: String::new(),
        start_utc: at(12, 30).timestamp(), end_utc: at(13, 30).timestamp(), all_day: false, location: None, join_url: None, html_link: None,
        guests: vec![], guests_omitted: false };
    assert_eq!(next_check(&at(8, 0), [&meeting]), time(16));
}
