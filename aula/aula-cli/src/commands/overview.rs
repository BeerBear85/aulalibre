//! `aula overview` -- 5-dages overblik per barn som HTML.
//!
//! Samler for de næste N skoledage (man-fre):
//! - Kalenderbegivenheder (ture, arrangementer, lektioner m.m.)
//! - Beskeder og opslag ("Overblik") fra de seneste dage
//! - Ugeplan/lektier fra Min Uddannelse-widget (ugebrev)
//! - Skolemad fra Pay4it-widget (bestilte retter)
//!
//! Alt personligt (navne, widget-ID'er, nøgleord) ligger i en YAML-fil,
//! som er gitignored. Se `overview.example.yaml` i repo-roden.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

use chrono::{Datelike, Duration, Local, NaiveDate, TimeZone as _, Weekday};
use clap::Args;
use serde::Deserialize;

use aula_api::enums::common::{FilterAndSortType, SortOrderEnum};
use aula_api::models::calendar::{EventSimpleDto, GetEventsParameters};
use aula_api::models::messaging::{GetThreadListArguments, MessageThreadSubscription};
use aula_api::models::posts::{GetPostApiParameters, PostApiDto};
use aula_api::services::{calendar, messaging, posts, widget};
use aula_api::session::Session;

use crate::output::strip_html_tags;
use crate::session_util::build_session;

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

/// Byg et HTML-overblik over de næste skoledage per barn.
#[derive(Debug, Args)]
pub struct OverviewCommand {
    /// Sti til YAML-konfiguration.
    #[arg(long, short, default_value = "overview.yaml")]
    config: PathBuf,
    /// Sti til HTML-output. Overskriver `output` i konfigurationen.
    #[arg(long, short)]
    out: Option<PathBuf>,
    /// Antal skoledage. Overskriver `days` i konfigurationen.
    #[arg(long)]
    days: Option<usize>,
    /// Vis Aula-widgets (ID og navn) og afslut. Brug det til at udfylde konfigurationen.
    #[arg(long)]
    list_widgets: bool,
    /// Lav et eksempel med opdigtede data (kræver ikke login).
    #[arg(long)]
    demo: bool,
}

// ---------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct OverviewConfig {
    /// Børn der skal med. Tom liste = alle børn fra Aula.
    children: Vec<ChildConfig>,
    days: Option<usize>,
    output: Option<PathBuf>,
    /// Hvor mange dage tilbage beskeder/opslag skal med.
    lookback_days: Option<i64>,
    /// Nøgleord der fremhæver beskeder/opslag (fx "tur", "udflugt").
    keywords: Vec<String>,
    /// Vis kun beskeder/opslag der matcher et nøgleord.
    only_keyword_matches: bool,
    ugeplan: Option<UgeplanConfig>,
    skolemad: Option<SkolemadConfig>,
}

#[derive(Debug, Deserialize, Clone)]
struct ChildConfig {
    /// Fornavn som i Aula (bruges til at matche).
    name: String,
    /// Valgfrit visningsnavn i overblikket.
    display_name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UgeplanConfig {
    widget_id: String,
    #[serde(default = "default_mu_api")]
    api_url: String,
    /// Link fra lektier til hvor de kan ses. Pladsholdere: {date} (ÅÅÅÅ-MM-DD), {week} (ÅÅÅÅ-Wuu).
    #[serde(default = "default_ugeplan_link")]
    link_url: String,
}

fn default_ugeplan_link() -> String {
    "https://www.aula.dk/portal/#/widgets/W0004V0001".to_string()
}

fn ugeplan_link(template: &str, d: NaiveDate) -> String {
    template
        .replace("{date}", &d.to_string())
        .replace("{week}", &iso_week(d))
}

/// Første linje, afkortet til `max` tegn. `true` hvis der er mere tekst end vist.
fn teaser(text: &str, max: usize) -> (String, bool) {
    let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let more_lines = text.trim().lines().filter(|l| !l.trim().is_empty()).count() > 1;
    if first.chars().count() > max {
        let cut: String = first.chars().take(max).collect();
        (format!("{}…", cut.trim_end()), true)
    } else {
        (first.to_string(), more_lines)
    }
}

#[derive(Debug, Deserialize)]
struct SkolemadConfig {
    widget_id: String,
    api_url: String,
}

fn default_mu_api() -> String {
    "https://api.minuddannelse.net/aula".to_string()
}

fn load_config(path: &PathBuf) -> OverviewConfig {
    match std::fs::read_to_string(path) {
        Ok(s) => match parse_config(&s) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("fejl: {}: {e}", path.display());
                std::process::exit(1);
            }
        },
        Err(_) => {
            eprintln!(
                "advarsel: {} findes ikke, bruger standardindstillinger (kopiér overview.example.yaml)",
                path.display()
            );
            OverviewConfig::default()
        }
    }
}

// ---------------------------------------------------------------------------
// Model for the report
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Child {
    first_name: String,
    display: String,
    inst_profile_id: Option<i64>,
    user_id: Option<String>,
}

#[derive(Debug, Default)]
struct ChildReport {
    events: BTreeMap<NaiveDate, Vec<EventItem>>,
    meals: BTreeMap<NaiveDate, Option<String>>,
    ugeplan: Vec<(String, String)>, // (uge, tekst) – noter der ikke kan knyttes til en dag
    homework: BTreeMap<NaiveDate, Vec<Task>>,
    messages: Vec<Item>,
    posts: Vec<Item>,
}

#[derive(Debug, Clone)]
struct EventItem {
    time: String,
    start: String,
    end: String,
    title: String,
    kind: String,
    is_lesson: bool,
}

#[derive(Debug, Clone)]
struct Task {
    subject: Option<String>,
    text: String,
}

#[derive(Debug, Clone)]
struct Item {
    date: String,
    title: String,
    text: String,
    hit: bool,
}

// ---------------------------------------------------------------------------
// Date helpers
// ---------------------------------------------------------------------------

/// De næste `n` hverdage fra og med `from`.
pub fn school_days(from: NaiveDate, n: usize) -> Vec<NaiveDate> {
    let mut out = Vec::with_capacity(n);
    let mut d = from;
    while out.len() < n {
        if !matches!(d.weekday(), Weekday::Sat | Weekday::Sun) {
            out.push(d);
        }
        d += Duration::days(1);
    }
    out
}

fn iso_week(d: NaiveDate) -> String {
    let w = d.iso_week();
    format!("{}-W{:02}", w.year(), w.week())
}

fn monday_of(d: NaiveDate) -> NaiveDate {
    d - Duration::days(d.weekday().num_days_from_monday() as i64)
}

fn parse_date(s: &str) -> Option<NaiveDate> {
    if let Some(dt) = to_dk(s) {
        return Some(dt.date());
    }
    s.get(..10)
        .and_then(|p| NaiveDate::parse_from_str(p, "%Y-%m-%d").ok())
}

/// Dansk tid (CET/CEST) for et UTC-tidspunkt. Beregnes selv i stedet for at
/// bruge systemets tidszone, som på Android ofte er UTC for Rust-kode.
/// Sommertid: sidste søndag i marts 01:00 UTC til sidste søndag i oktober 01:00 UTC.
fn dk_from_utc(utc: chrono::NaiveDateTime) -> chrono::NaiveDateTime {
    let last_sunday = |month: u32| {
        let first_next = if month == 12 {
            NaiveDate::from_ymd_opt(utc.year() + 1, 1, 1)
        } else {
            NaiveDate::from_ymd_opt(utc.year(), month + 1, 1)
        }
        .unwrap();
        let last = first_next - Duration::days(1);
        let back = last.weekday().num_days_from_sunday() as i64;
        (last - Duration::days(back)).and_hms_opt(1, 0, 0).unwrap()
    };
    let summer = utc >= last_sunday(3) && utc < last_sunday(10);
    utc + Duration::hours(if summer { 2 } else { 1 })
}

/// Nu, i dansk tid.
fn dk_now() -> chrono::NaiveDateTime {
    dk_from_utc(chrono::Utc::now().naive_utc())
}

/// Aula-tidsstempel → dansk lokal tid. Med offset (fx `+00:00`/`Z`)
/// omregnes til dansk tid; uden offset antages det allerede at være lokal tid.
fn to_dk(s: &str) -> Option<chrono::NaiveDateTime> {
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(dk_from_utc(dt.naive_utc()));
    }
    chrono::NaiveDateTime::parse_from_str(s.get(..19)?, "%Y-%m-%dT%H:%M:%S").ok()
}

fn weekday_da(d: NaiveDate) -> &'static str {
    match d.weekday() {
        Weekday::Mon => "Mandag",
        Weekday::Tue => "Tirsdag",
        Weekday::Wed => "Onsdag",
        Weekday::Thu => "Torsdag",
        Weekday::Fri => "Fredag",
        Weekday::Sat => "Lørdag",
        Weekday::Sun => "Søndag",
    }
}

fn first_word(s: &str) -> String {
    s.split_whitespace().next().unwrap_or("").to_lowercase()
}

fn matches_keywords(text: &str, keywords: &[String]) -> bool {
    let t = text.to_lowercase();
    keywords.iter().any(|k| t.contains(&k.to_lowercase()))
}

/// HTML -> læsbar tekst med linjeskift bevaret.
pub fn html_to_text(html: &str) -> String {
    // Linjeskift før alle <br ...>-varianter (også med attributter).
    let mut s = String::with_capacity(html.len());
    let lower = html.to_lowercase();
    // to_lowercase kan ændre længden for sjældne tegn; så springes trinnet over.
    let lower = if lower.len() == html.len() { lower } else { String::new() };
    let mut last = 0;
    for (i, _) in lower.match_indices("<br") {
        if lower[i + 3..].starts_with(|c: char| c == '>' || c == '/' || c.is_whitespace()) {
            s.push_str(&html[last..i]);
            s.push('\n');
            last = i;
        }
    }
    s.push_str(&html[last..]);
    for tag in ["</p>", "</li>", "</div>", "</h1>", "</h2>", "</h3>", "</tr>"] {
        s = s.replace(tag, &format!("{tag}\n"));
        s = s.replace(&tag.to_uppercase(), &format!("{tag}\n"));
    }
    s = s.replace("<li>", "• ");
    let text = strip_html_tags(&s);
    let mut out = String::new();
    let mut blank = 0;
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() {
            blank += 1;
            if blank == 1 && !out.is_empty() {
                out.push('\n');
            }
        } else {
            blank = 0;
            out.push_str(l);
            out.push('\n');
        }
    }
    out.trim().to_string()
}

pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// ---------------------------------------------------------------------------
// Handler
// ---------------------------------------------------------------------------

pub async fn handle(cmd: &OverviewCommand, env_override: Option<&str>) {
    let cfg = load_config(&cmd.config);
    let out_path = cmd
        .out
        .clone()
        .or(cfg.output.clone())
        .unwrap_or_else(|| PathBuf::from("overblik.html"));

    if cmd.demo {
        let html = demo_html(cmd.days.or(cfg.days));
        std::fs::write(&out_path, html).expect("kunne ikke skrive demo");
        println!("Demo skrevet til {}", out_path.display());
        return;
    }

    let mut session = build_session(env_override);
    if let Err(e) = session.ensure_context_initialized().await {
        eprintln!("fejl: kunne ikke initialisere session: {e}");
        eprintln!("Log ind igen med: aula auth login --manual");
        std::process::exit(1);
    }

    if cmd.list_widgets {
        list_widgets(&mut session).await;
        return;
    }

    let generated = match generate(&mut session, &cfg, cmd.days).await {
        Ok(g) => g,
        Err(e) => {
            eprintln!("fejl: {e}");
            std::process::exit(1);
        }
    };
    if let Err(e) = std::fs::write(&out_path, &generated.html) {
        eprintln!("fejl: kunne ikke skrive {}: {e}", out_path.display());
        std::process::exit(1);
    }
    for w in &generated.warnings {
        eprintln!("advarsel: {w}");
    }
    println!("Overblik skrevet til {}", out_path.display());
}

// ---------------------------------------------------------------------------
// Genbrugelig kerne (bruges også af Android-appen, se aula/aula-android)
// ---------------------------------------------------------------------------

/// Resultatet af en kørsel: færdig HTML + ikke-fatale advarsler.
pub struct Generated {
    pub html: String,
    pub warnings: Vec<String>,
}

/// Parse en YAML-konfiguration (samme format som overview.yaml).
pub fn parse_config(yaml: &str) -> Result<OverviewConfig, String> {
    if yaml.trim().is_empty() {
        return Ok(OverviewConfig::default());
    }
    serde_yaml::from_str(yaml).map_err(|e| format!("ugyldig konfiguration: {e}"))
}

/// HTML med opdigtede data (kræver ikke login).
pub fn demo_html(n_days: Option<usize>) -> String {
    let today = dk_now().date();
    let days = school_days(today, n_days.unwrap_or(5));
    let (children, reports, shared, dcfg) = demo_data(&days);
    render_html(&children, &reports, &shared, &days, &[], &dcfg)
}

/// Hent alt fra Aula og byg HTML. Sessionen skal være logget ind.
pub async fn generate(
    session: &mut Session,
    cfg: &OverviewConfig,
    days_override: Option<usize>,
) -> Result<Generated, String> {
    let n_days = days_override.or(cfg.days).unwrap_or(5);
    let lookback = cfg.lookback_days.unwrap_or(7);

    let today = dk_now().date();
    let days = school_days(today, n_days);
    let (first, last) = (days[0], *days.last().unwrap());

    session
        .ensure_context_initialized()
        .await
        .map_err(|e| format!("kunne ikke initialisere session: {e}"))?;

    let children = resolve_children(session, cfg);
    if children.is_empty() {
        return Err("ingen børn fundet i Aula-profilen (tjek 'children' i konfigurationen)".into());
    }
    let mut reports: Vec<ChildReport> = children.iter().map(|_| ChildReport::default()).collect();
    let mut shared = ChildReport::default();
    let mut warnings: Vec<String> = Vec::new();

    // -- Kalender ------------------------------------------------------------
    let params = GetEventsParameters {
        inst_profile_ids: Some(session.all_institution_profile_ids()),
        resource_ids: None,
        start: Some(first.to_string()),
        end: Some((last + Duration::days(1)).to_string()),
        specific_types: None,
        school_calendar_institution_codes: None,
    };
    match calendar::get_events(session, &params).await {
        Ok(events) => assign_events(&events, &children, &mut reports, &mut shared, &days),
        Err(e) => warnings.push(format!("Kalender: {e}")),
    }

    // -- Beskeder ------------------------------------------------------------
    let since = today - Duration::days(lookback);
    // Nyeste først: ellers indeholder side 0 tilfældige (ofte gamle) tråde.
    let args = GetThreadListArguments {
        folder_id: None,
        filter_type: None,
        sort_type: Some(FilterAndSortType::SortDate),
        sort_order: Some(SortOrderEnum::Descending),
        page: Some(0),
        thread_ids: None,
        mail_box_owner_type: None,
        mail_box_owners: None,
        active_children: None,
    };
    match messaging::get_thread_list(session, &args).await {
        Ok(list) => {
            for t in list.threads.unwrap_or_default() {
                if let Some(item) = thread_item(&t, since, cfg) {
                    let targets = thread_children(&t, &children);
                    push_item(targets, item, &mut reports, &mut shared, |r| &mut r.messages);
                }
            }
        }
        Err(e) => warnings.push(format!("Beskeder: {e}")),
    }

    // -- Opslag (Overblik) ---------------------------------------------------
    let pparams = GetPostApiParameters {
        parent: Some("profile".to_string()),
        group_id: None,
        is_important: None,
        creator_portal_role: None,
        institution_profile_ids: Some(session.all_institution_profile_ids()),
        related_institutions: None,
        own_post: false,
        is_unread: false,
        is_bookmarked: false,
        limit: Some(30),
        index: Some(0),
    };
    match posts::get_posts(session, &pparams).await {
        Ok(res) => {
            for p in res.posts.unwrap_or_default() {
                if let Some(item) = post_item(&p, since, cfg) {
                    let targets = post_children(&p, &children);
                    push_item(targets, item, &mut reports, &mut shared, |r| &mut r.posts);
                }
            }
        }
        Err(e) => warnings.push(format!("Opslag: {e}")),
    }

    // -- Ugeplan (Min Uddannelse) -------------------------------------------
    if let Some(ref ug) = cfg.ugeplan {
        let mut weeks: Vec<NaiveDate> = days.iter().map(|d| monday_of(*d)).collect();
        weeks.dedup();
        if let Err(e) = fetch_ugeplan(session, ug, &weeks, &children, &mut reports).await {
            warnings.push(format!("Ugeplan: {e}"));
        }
    }

    // -- Skolemad (Pay4it) ---------------------------------------------------
    if let Some(ref sm) = cfg.skolemad {
        let mut weeks: Vec<NaiveDate> = days.iter().map(|d| monday_of(*d)).collect();
        weeks.dedup();
        if let Err(e) = fetch_skolemad(session, sm, &weeks, &children, &mut reports).await {
            warnings.push(format!("Skolemad: {e}"));
        }
    }

    let html = render_html(&children, &reports, &shared, &days, &warnings, cfg);
    Ok(Generated { html, warnings })
}

async fn list_widgets(session: &mut Session) {
    let v: serde_json::Value = match session
        .get("?method=profiles.getProfileContext&portalrole=guardian")
        .await
    {
        Ok(v) => v,
        Err(e) => {
            eprintln!("fejl: {e}");
            std::process::exit(1);
        }
    };
    let root = v.get("data").unwrap_or(&v);
    let list = root
        .pointer("/pageConfiguration/widgetConfigurations")
        .and_then(|x| x.as_array());
    match list {
        Some(ws) => {
            for w in ws {
                let id = w.pointer("/widget/widgetId").map(|x| x.to_string()).unwrap_or_default();
                let name = w.pointer("/widget/name").and_then(|x| x.as_str()).unwrap_or("");
                println!("{:<8} {}", id.trim_matches('"'), name);
            }
        }
        None => println!("Ingen widgets fundet i profilkonteksten."),
    }
}

// ---------------------------------------------------------------------------
// Children
// ---------------------------------------------------------------------------

fn resolve_children(session: &Session, cfg: &OverviewConfig) -> Vec<Child> {
    let mut all = Vec::new();
    if let Some(pd) = session.profile_data() {
        for p in &pd.profiles {
            for c in p.children.as_deref().unwrap_or_default() {
                let name = c.name.clone().unwrap_or_default();
                let first = c
                    .institution_profile
                    .as_ref()
                    .and_then(|ip| ip.first_name.clone())
                    .unwrap_or_else(|| name.split_whitespace().next().unwrap_or("").to_string());
                if all.iter().any(|x: &Child| x.user_id == c.user_id && c.user_id.is_some()) {
                    continue;
                }
                all.push(Child {
                    display: first.clone(),
                    first_name: first,
                    inst_profile_id: c.institution_profile.as_ref().and_then(|ip| ip.id),
                    user_id: c.user_id.clone(),
                });
            }
        }
    }
    if cfg.children.is_empty() {
        return all;
    }
    cfg.children
        .iter()
        .filter_map(|cc| {
            let found = all
                .iter()
                .find(|c| c.first_name.to_lowercase() == cc.name.to_lowercase());
            if found.is_none() {
                eprintln!("advarsel: barnet '{}' blev ikke fundet i Aula", cc.name);
            }
            found.map(|c| Child {
                display: cc.display_name.clone().unwrap_or_else(|| c.first_name.clone()),
                ..c.clone()
            })
        })
        .collect()
}

fn child_index_by_name(children: &[Child], name: &str) -> Option<usize> {
    let fw = first_word(name);
    children
        .iter()
        .position(|c| first_word(&c.first_name) == fw)
}

fn push_item(
    targets: Vec<usize>,
    item: Item,
    reports: &mut [ChildReport],
    shared: &mut ChildReport,
    field: impl Fn(&mut ChildReport) -> &mut Vec<Item>,
) {
    if targets.is_empty() {
        field(shared).push(item);
    } else {
        for i in targets {
            field(&mut reports[i]).push(item.clone());
        }
    }
}

// ---------------------------------------------------------------------------
// Calendar
// ---------------------------------------------------------------------------

fn assign_events(
    events: &[EventSimpleDto],
    children: &[Child],
    reports: &mut [ChildReport],
    shared: &mut ChildReport,
    days: &[NaiveDate],
) {
    for ev in events {
        if ev.is_deleted {
            continue;
        }
        let Some(start) = ev.start_date_time.as_deref().and_then(parse_date) else {
            continue;
        };
        let end = ev
            .end_date_time
            .as_deref()
            .and_then(parse_date)
            .unwrap_or(start);
        let time = if ev.all_day.unwrap_or(false) {
            "Hele dagen".to_string()
        } else {
            let t = |s: Option<&str>| s.and_then(to_dk).map(|d| d.format("%H:%M").to_string()).unwrap_or_default();
            format!("{}–{}", t(ev.start_date_time.as_deref()), t(ev.end_date_time.as_deref()))
        };
        let hhmm = |s: Option<&str>| s.and_then(to_dk).map(|d| d.format("%H:%M").to_string()).unwrap_or_default();
        let raw_type = ev.event_type.as_deref().unwrap_or("");
        let item = EventItem {
            time,
            start: hhmm(ev.start_date_time.as_deref()),
            end: hhmm(ev.end_date_time.as_deref()),
            title: ev.title.clone().unwrap_or_else(|| "(uden titel)".into()),
            kind: event_kind_da(raw_type),
            is_lesson: raw_type.eq_ignore_ascii_case("lesson") || ev.lesson.is_some(),
        };
        let belongs = ev.belongs_to_profiles.clone().unwrap_or_default();
        let targets: Vec<usize> = children
            .iter()
            .enumerate()
            .filter(|(_, c)| c.inst_profile_id.is_some_and(|id| belongs.contains(&id)))
            .map(|(i, _)| i)
            .collect();
        for d in days.iter().filter(|d| **d >= start && **d <= end) {
            if targets.is_empty() {
                shared.events.entry(*d).or_default().push(item.clone());
            } else {
                for &i in &targets {
                    reports[i].events.entry(*d).or_default().push(item.clone());
                }
            }
        }
    }
    for r in reports.iter_mut().chain(std::iter::once(shared)) {
        for v in r.events.values_mut() {
            v.sort_by(|a, b| a.time.cmp(&b.time).then_with(|| a.title.cmp(&b.title)));
            // Samme begivenhed kan komme flere gange (én pr. institutionsprofil).
            v.dedup_by(|a, b| a.time == b.time && a.title == b.title);
        }
    }
}

fn event_kind_da(t: &str) -> String {
    match t.to_lowercase().as_str() {
        "lesson" => "Lektion",
        "excursion" => "Tur",
        "schoolholiday" | "holiday" => "Ferie/fri",
        "presenceholiday" => "Fri",
        "parentalmeeting" => "Forældremøde",
        "schoolhomemeeting" => "Skole-hjem",
        "event" => "Begivenhed",
        "birthday" => "Fødselsdag",
        "other" => "Andet",
        "" => "",
        other => return other.to_string(),
    }
    .to_string()
}

// ---------------------------------------------------------------------------
// Messages / posts
// ---------------------------------------------------------------------------

fn thread_item(t: &MessageThreadSubscription, since: NaiveDate, cfg: &OverviewConfig) -> Option<Item> {
    let lm = t.latest_message.as_ref()?;
    let date = lm.send_date_time.as_deref().and_then(parse_date)?;
    if date < since {
        return None;
    }
    let title = t.subject.clone().unwrap_or_default();
    let text = lm
        .text
        .as_ref()
        .and_then(|x| x.html.as_deref())
        .map(html_to_text)
        .unwrap_or_default();
    let hit = matches_keywords(&format!("{title} {text}"), &cfg.keywords);
    if cfg.only_keyword_matches && !hit {
        return None;
    }
    Some(Item { date: date.to_string(), title, text, hit })
}

fn thread_children(t: &MessageThreadSubscription, children: &[Child]) -> Vec<usize> {
    let mut v = Vec::new();
    for rc in t.regarding_children.as_deref().unwrap_or_default() {
        if let Some(i) = rc.display_name.as_deref().and_then(|n| child_index_by_name(children, n)) {
            if !v.contains(&i) {
                v.push(i);
            }
        }
    }
    v
}

fn post_item(p: &PostApiDto, since: NaiveDate, cfg: &OverviewConfig) -> Option<Item> {
    let date = p
        .publish_at
        .as_deref()
        .or(p.time_stamp.as_deref())
        .and_then(parse_date)?;
    if date < since {
        return None;
    }
    let title = p.title.clone().unwrap_or_default();
    let text = p
        .content
        .as_ref()
        .and_then(|x| x.html.as_deref())
        .map(html_to_text)
        .unwrap_or_default();
    let hit = p.is_important || matches_keywords(&format!("{title} {text}"), &cfg.keywords);
    if cfg.only_keyword_matches && !hit {
        return None;
    }
    Some(Item { date: date.to_string(), title, text, hit })
}

fn post_children(_p: &PostApiDto, _children: &[Child]) -> Vec<usize> {
    // Opslag er typisk delt med en gruppe/klasse, ikke et bestemt barn.
    // De vises derfor fælles.
    Vec::new()
}

// ---------------------------------------------------------------------------
// Widgets
// ---------------------------------------------------------------------------

async fn widget_token(session: &mut Session, widget_id: &str) -> Result<String, String> {
    let v = widget::get_aula_token(session, widget_id)
        .await
        .map_err(|e| format!("kunne ikke hente token for widget {widget_id}: {e}"))?;
    let tok = match &v {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Object(o) => o
            .get("token")
            .or_else(|| o.get("data"))
            .and_then(|x| x.as_str())
            .map(String::from),
        _ => None,
    };
    tok.map(|t| t.trim_start_matches("Bearer ").to_string())
        .ok_or_else(|| format!("uventet token-svar for widget {widget_id}"))
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .expect("http client")
}

async fn guardian_user_id(session: &mut Session) -> Result<String, String> {
    let v: serde_json::Value = session
        .get("?method=profiles.getProfileContext&portalrole=guardian")
        .await
        .map_err(|e| format!("profilkontekst: {e}"))?;
    let uid = v.get("userId").or_else(|| v.get("data").and_then(|d| d.get("userId")));
    match uid {
        Some(serde_json::Value::String(s)) => Ok(s.clone()),
        Some(serde_json::Value::Number(n)) => Ok(n.to_string()),
        _ => Err("fandt ikke forælderens userId".into()),
    }
}

async fn fetch_ugeplan(
    session: &mut Session,
    cfg: &UgeplanConfig,
    weeks: &[NaiveDate],
    children: &[Child],
    reports: &mut [ChildReport],
) -> Result<(), String> {
    let token = widget_token(session, &cfg.widget_id).await?;
    let guardian = guardian_user_id(session).await?;
    let child_ids: Vec<String> = children.iter().filter_map(|c| c.user_id.clone()).collect();
    let client = http();
    // "Ugeplan forældre" (widget 0004) leveres af Meebook, ikke Min Uddannelse.
    if cfg.api_url.contains("meebook") {
        return fetch_meebook(&client, &cfg.api_url, &token, &guardian, &child_ids, weeks, children, reports).await;
    }
    for monday in weeks {
        let week = iso_week(*monday);
        let url = format!(
            "{}/ugebrev?assuranceLevel=2&childFilter={}&currentWeekNumber={}&isMobileApp=false&placement=narrow&sessionUUID={}&userProfile=guardian",
            cfg.api_url.trim_end_matches('/'),
            child_ids.join(","),
            week,
            guardian
        );
        let resp = client
            .get(&url)
            .bearer_auth(&token)
            .header("accept", "application/json")
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {} for uge {week}", resp.status()));
        }
        let v: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        for person in v.get("personer").and_then(|p| p.as_array()).into_iter().flatten() {
            let name = person.get("navn").and_then(|n| n.as_str()).unwrap_or("");
            let Some(i) = child_index_by_name(children, name) else { continue };
            for inst in person.get("institutioner").and_then(|x| x.as_array()).into_iter().flatten() {
                for ub in inst.get("ugebreve").and_then(|x| x.as_array()).into_iter().flatten() {
                    if let Some(html) = ub.get("indhold").and_then(|x| x.as_str()) {
                        let text = html_to_text(html);
                        if !text.is_empty() {
                            reports[i].ugeplan.push((week.clone(), text));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Meebook-ugeplan: `[{"name":"..","weekPlan":[{"date":"..","tasks":[{"pill":"..","content":"<html>"}]}]}]`.
#[allow(clippy::too_many_arguments)]
async fn fetch_meebook(
    client: &reqwest::Client,
    api_url: &str,
    token: &str,
    guardian: &str,
    child_ids: &[String],
    weeks: &[NaiveDate],
    children: &[Child],
    reports: &mut [ChildReport],
) -> Result<(), String> {
    let filter: String = child_ids.iter().map(|c| format!("&childFilter[]={c}")).collect();
    for monday in weeks {
        let week = iso_week(*monday);
        let url = format!(
            "{}/relatedweekplan/all?currentWeekNumber={}&userProfile=guardian{}",
            api_url.trim_end_matches('/'),
            week,
            filter
        );
        let resp = client
            .get(&url)
            .header("Authorization", token)
            .header("accept", "application/json")
            .header("sessionUUID", guardian)
            .header("X-Version", "1.0")
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("Meebook HTTP {} for uge {week}", resp.status()));
        }
        let v: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        for (name, plan) in parse_meebook_days(&v) {
            let Some(i) = child_index_by_name(children, &name) else { continue };
            for (label, tasks) in plan {
                match meebook_label_to_date(&label, *monday) {
                    Some(d) => reports[i].homework.entry(d).or_default().extend(tasks),
                    None => {
                        let text = tasks
                            .iter()
                            .map(|t| match &t.subject {
                                Some(s) => format!("• {s}: {}", t.text),
                                None => format!("• {}", t.text),
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        reports[i].ugeplan.push((format!("{week} · {label}"), text));
                    }
                }
            }
        }
    }
    Ok(())
}

/// Meebook-svar -> per barn: liste af (dagsetiket, opgaver).
type DayPlan = Vec<(String, Vec<Task>)>;

fn parse_meebook_days(v: &serde_json::Value) -> Vec<(String, DayPlan)> {
    let mut out = Vec::new();
    for person in v.as_array().into_iter().flatten() {
        let name = person.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string();
        let mut days = Vec::new();
        for day in person.get("weekPlan").and_then(|x| x.as_array()).into_iter().flatten() {
            let label = day.get("date").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let tasks: Vec<Task> = day
                .get("tasks")
                .and_then(|x| x.as_array())
                .into_iter()
                .flatten()
                .filter_map(|t| {
                    let text = t.get("content").and_then(|x| x.as_str()).map(html_to_text).unwrap_or_default();
                    if text.is_empty() {
                        return None;
                    }
                    let subject = t.get("pill").and_then(|x| x.as_str()).filter(|p| !p.is_empty()).map(String::from);
                    Some(Task { subject, text })
                })
                .collect();
            if !tasks.is_empty() {
                days.push((label, tasks));
            }
        }
        out.push((name, days));
    }
    out
}

/// "mandag 14. dec." / "2026-12-14" -> dato i ugen der starter `monday`.
fn meebook_label_to_date(label: &str, monday: NaiveDate) -> Option<NaiveDate> {
    if let Some(d) = parse_date(label) {
        return Some(d);
    }
    let n: u32 = label
        .split(|c: char| !c.is_ascii_digit())
        .find(|p| !p.is_empty())?
        .parse()
        .ok()?;
    (0..7).map(|k| monday + Duration::days(k)).find(|d| d.day() == n)
}

async fn fetch_skolemad(
    session: &mut Session,
    cfg: &SkolemadConfig,
    weeks: &[NaiveDate],
    children: &[Child],
    reports: &mut [ChildReport],
) -> Result<(), String> {
    let token = widget_token(session, &cfg.widget_id).await?;
    let child_ids: Vec<String> = children.iter().filter_map(|c| c.user_id.clone()).collect();
    let client = http();
    for monday in weeks {
        let date = Local
            .from_local_datetime(&monday.and_hms_opt(0, 0, 0).unwrap())
            .single()
            .map(|d| d.to_rfc3339())
            .unwrap_or_else(|| format!("{monday}T00:00:00"));
        let body = serde_json::json!({ "aulaToken": token, "childs": child_ids, "date": date });
        let resp = client
            .post(&cfg.api_url)
            .json(&body)
            .header("Accept", "application/json, text/plain, */*")
            .header("Origin", "https://www.aula.dk")
            .header("Referer", "https://www.aula.dk/")
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {} for uge {}", resp.status(), iso_week(*monday)));
        }
        let v: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        for (name, day_map) in parse_meals(&v) {
            if let Some(i) = child_index_by_name(children, &name) {
                reports[i].meals.extend(day_map);
            }
        }
    }
    Ok(())
}

/// Pay4it-svar: `{"Wallets":[{"Name":"..","Dates":{"YYYY-MM-DD..":["ret", ..]}}]}`.
pub fn parse_meals(v: &serde_json::Value) -> Vec<(String, BTreeMap<NaiveDate, Option<String>>)> {
    let mut out = Vec::new();
    for w in v.get("Wallets").and_then(|x| x.as_array()).into_iter().flatten() {
        let name = w.get("Name").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let mut m = BTreeMap::new();
        if let Some(dates) = w.get("Dates").and_then(|x| x.as_object()) {
            for (k, dishes) in dates {
                let Some(d) = parse_date(k) else { continue };
                let list: Vec<&str> = dishes
                    .as_array()
                    .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
                    .unwrap_or_default();
                m.insert(d, if list.is_empty() { None } else { Some(list.join("; ")) });
            }
        }
        out.push((name, m));
    }
    out
}

// ---------------------------------------------------------------------------
// HTML
// ---------------------------------------------------------------------------

const CSS: &str = r#"
:root{--bg:#f3f5f7;--card:#fff;--ink:#17232d;--mute:#687784;--line:#e2e7eb;--acc:#1f6f8b;--accbg:#e7f2f6;
--hi:#fff1cc;--hiink:#7a5200;--warn:#c2410c;--k0:#2f7fd8;--k1:#d9467a;--k2:#2a9d6f;--k3:#8a5cd6}
@media (prefers-color-scheme:dark){:root{--bg:#0f1519;--card:#182128;--ink:#e6edf2;--mute:#90a1ae;--line:#26323b;
--acc:#6cc0dd;--accbg:#173039;--hi:#3b3018;--hiink:#f4cf7a;--warn:#fb923c}}
*{box-sizing:border-box}
body{margin:0;font:15px/1.45 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;background:var(--bg);color:var(--ink)}
.wrap{max-width:1500px;margin:0 auto;padding:12px}
header{display:flex;flex-wrap:wrap;align-items:baseline;gap:4px 12px;padding:4px 4px 10px}
h1{font-size:1.35rem;margin:0}.muted{color:var(--mute)}.small{font-size:.82rem}
.legend{display:flex;gap:12px;margin-left:auto}.legend span{display:flex;align-items:center;gap:6px;font-weight:600}
.dot{width:10px;height:10px;border-radius:50%;background:var(--kc);display:inline-block;flex:none}
.card{background:var(--card);border:1px solid var(--line);border-radius:14px;padding:12px 14px}
.husk{margin-bottom:12px;border-left:4px solid var(--acc)}
.husk h2,.more h2{font-size:1rem;margin:0 0 6px}
.husk ul{list-style:none;margin:0;padding:0;display:grid;gap:4px}
.husk li{display:flex;gap:8px;align-items:baseline}.husk .when{min-width:74px;color:var(--mute);font-size:.85rem}
.warn{border-left:4px solid var(--warn);margin-bottom:12px}
.daynav{display:flex;gap:6px;overflow-x:auto;position:sticky;top:0;z-index:2;background:var(--bg);padding:6px 0 8px}
.daynav a{flex:none;padding:5px 12px;border-radius:999px;background:var(--card);border:1px solid var(--line);color:var(--ink);text-decoration:none;font-size:.88rem}
.daynav a.today{border-color:var(--acc)}
.daynav a.on{background:var(--acc);border-color:var(--acc);color:#fff}
.week{display:grid;gap:12px;grid-template-columns:1fr}
@media (min-width:1100px){.week{grid-template-columns:repeat(var(--n),minmax(0,1fr))}.daynav{display:none}}
.day{display:flex;flex-direction:column;gap:10px;scroll-margin-top:52px}
.day.today{border:2px solid var(--acc)}
.dayhead{display:flex;align-items:baseline;gap:8px}.dayhead h3{margin:0;font-size:1.05rem}
.badge{font-size:.72rem;font-weight:700;padding:2px 8px;border-radius:999px;background:var(--accbg);color:var(--acc)}
.evt{background:var(--hi);color:var(--hiink);border-radius:10px;padding:6px 10px;font-size:.88rem}
.evt b{font-weight:700}
.kid{border-top:1px solid var(--line);padding-top:8px;display:grid;gap:5px}
.kidhead{display:flex;align-items:center;gap:6px;font-weight:700}
.kidhead .muted{font-weight:400;margin-left:auto;font-size:.85rem}
.line{display:flex;gap:8px;align-items:baseline;font-size:.9rem}.line .ic{width:18px;text-align:center;flex:none}
.hw{margin:0;padding:0;list-style:none;display:grid;gap:3px}
.hw li{font-size:.88rem}
.pins details>summary{color:var(--ink);font-size:.95rem}.pinlist{display:grid;gap:4px;margin-top:6px}
.pin{border-top:1px solid var(--line);padding-top:4px}.pin>summary{color:var(--ink);font-size:.9rem}.pin .pre{margin:4px 0 4px 14px}.pin .open{margin-left:14px}.husk details>summary{color:var(--ink);font-size:.95rem}
.hwd>summary{color:var(--ink);font-size:.88rem}.hwd>summary::before{content:""}.hwd[open]>summary::before{content:""}
.hwd>summary::after{content:" ▸";color:var(--mute);font-size:.75rem}.hwd[open]>summary::after{content:" ▾"}
.hwd .pre{margin:4px 0 2px 22px;padding-left:8px;border-left:2px solid var(--line)}
.open{font-size:.78rem;color:var(--acc);text-decoration:none;white-space:nowrap}.hwd .open{display:inline-block;margin:2px 0 0 30px}.subj{display:inline-block;font-size:.72rem;font-weight:700;padding:1px 7px;border-radius:6px;background:var(--accbg);color:var(--acc);margin-right:5px}
details>summary{cursor:pointer;font-size:.85rem;color:var(--mute);list-style:none}
details>summary::-webkit-details-marker{display:none}details>summary::before{content:"▸ "}details[open]>summary::before{content:"▾ "}
.chips{display:flex;flex-wrap:wrap;gap:4px;margin-top:5px}
.chip{font-size:.78rem;padding:2px 7px;border-radius:6px;border:1px solid var(--line);white-space:nowrap}
.chip b{font-weight:600;color:var(--mute);margin-right:3px}
.empty{font-size:.88rem;color:var(--mute);font-style:italic}
.more{display:grid;gap:12px;margin-top:12px}@media (min-width:900px){.more{grid-template-columns:1fr 1fr}}
.item{border-top:1px solid var(--line);padding:8px 0}.item:first-of-type{border-top:0}
.item.hit{background:var(--hi);margin:0 -8px;padding:8px;border-radius:8px;border-top:0}
.pre{white-space:pre-line;font-size:.88rem;margin-top:4px}
.tag{font-size:.72rem;font-weight:700;color:var(--kc)}
"#;

/// Idrætslektion? Skemaet bruger fx "IDR"; fanger også "Idræt".
fn is_pe(title: &str) -> bool {
    let t = title.to_lowercase();
    t.contains("idræt") || t.split(|c: char| !c.is_alphanumeric()).any(|w| w == "idr")
}

fn kind_suffix(kind: &str) -> String {
    if kind.is_empty() || kind == "Begivenhed" {
        String::new()
    } else {
        format!(" · {}", esc(kind))
    }
}

fn day_label(d: NaiveDate) -> String {
    const M: [&str; 12] = ["jan", "feb", "mar", "apr", "maj", "jun", "jul", "aug", "sep", "okt", "nov", "dec"];
    format!("{}. {}", d.day(), M[d.month0() as usize])
}

fn short_wd(d: NaiveDate) -> &'static str {
    &weekday_da(d)[..3]
}

fn rel_badge(d: NaiveDate, days: &[NaiveDate]) -> Option<&'static str> {
    let today = dk_now().date();
    if d == today {
        Some("I dag")
    } else if days.iter().find(|x| **x > today) == Some(&d) {
        Some(if d == today + Duration::days(1) { "I morgen" } else { "Næste skoledag" })
    } else {
        None
    }
}

fn render_html(
    children: &[Child],
    reports: &[ChildReport],
    shared: &ChildReport,
    days: &[NaiveDate],
    warnings: &[String],
    cfg: &OverviewConfig,
) -> String {
    let mut h = String::new();
    let now = dk_now().format("%d/%m %H:%M");
    let today = dk_now().date();
    let kc = |i: usize| format!("--kc:var(--k{})", i % 4);
    let _ = write!(
        h,
        "<!DOCTYPE html><html lang=\"da\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>Aula-overblik</title><style>{CSS}</style></head><body><div class=\"wrap\">"
    );
    let _ = write!(
        h,
        "<header><h1>Ugen der kommer</h1><span class=\"muted small\">{} – {} · opdateret {now}</span><div class=\"legend\">",
        day_label(days[0]),
        day_label(*days.last().unwrap())
    );
    for (i, c) in children.iter().enumerate() {
        let _ = write!(h, "<span style=\"{}\"><i class=\"dot\"></i>{}</span>", kc(i), esc(&c.display));
    }
    h.push_str("</div></header>");

    if !warnings.is_empty() {
        h.push_str("<div class=\"card warn\"><strong>Noget kunne ikke hentes</strong><ul class=\"small\">");
        for w in warnings {
            let _ = write!(h, "<li>{}</li>", esc(w));
        }
        h.push_str("</ul></div>");
    }

    // -- Husk -----------------------------------------------------------------
    let mut husk: Vec<(Option<NaiveDate>, String, String)> = Vec::new();
    let next_day = days.iter().copied().find(|d| *d > today).unwrap_or(days[0]);
    for d in days {
        let when = format!("{} {}", short_wd(*d), d.day());
        for e in shared.events.get(d).into_iter().flatten().filter(|e| !e.is_lesson) {
            husk.push((Some(*d), when.clone(), format!("📅 <b>{}</b> <span class=\"muted\">· alle · {}</span>", esc(&e.title), esc(&e.time))));
        }
        // Én linje pr. dag med alle børn, der har idræt.
        let pe_tags: Vec<String> = children
            .iter()
            .zip(reports)
            .enumerate()
            .filter(|(_, (_, r))| r.events.get(d).into_iter().flatten().any(|e| e.is_lesson && is_pe(&e.title)))
            .map(|(i, (c, _))| format!("<span class=\"tag\" style=\"{}\">{}</span>", kc(i), esc(&c.display)))
            .collect();
        if !pe_tags.is_empty() {
            husk.push((Some(*d), when.clone(), format!("👟 <b>Husk idrætstøj</b> {}", pe_tags.join(" "))));
        }
        for (i, (c, r)) in children.iter().zip(reports).enumerate() {
            for e in r.events.get(d).into_iter().flatten().filter(|e| !e.is_lesson) {
                husk.push((
                    Some(*d),
                    when.clone(),
                    format!(
                        "📅 <b>{}</b> <span class=\"tag\" style=\"{}\">{}</span> <span class=\"muted\">· {}</span>",
                        esc(&e.title),
                        kc(i),
                        esc(&c.display),
                        esc(&e.time)
                    ),
                ));
            }
        }
    }
    // Ugeplan til næste skoledag: én fold-ud med hvert punkt (barn, fag) der kan foldes ud til hele teksten.
    let hw_next: Vec<(usize, &Task)> = reports
        .iter()
        .enumerate()
        .flat_map(|(i, r)| r.homework.get(&next_day).into_iter().flatten().map(move |t| (i, t)))
        .collect();
    if !hw_next.is_empty() {
        let link = cfg.ugeplan.as_ref().map(|u| ugeplan_link(&u.link_url, next_day));
        let open = link
            .as_deref()
            .map(|l| format!("<a class=\"open\" href=\"{}\" target=\"_blank\" rel=\"noopener\">Se i ugeplanen ↗</a>", esc(l)))
            .unwrap_or_default();
        let mut t = format!(
            "<details><summary>📚 <b>Ugeplan til {} ({})</b></summary><div class=\"pinlist\">",
            weekday_da(next_day).to_lowercase(),
            hw_next.len()
        );
        for (i, task) in &hw_next {
            let subj = task.subject.as_deref().map(|s| format!("<span class=\"subj\">{}</span>", esc(s))).unwrap_or_default();
            let (short, more) = teaser(&task.text, 50);
            let full = if more { format!("<div class=\"pre\">{}</div>", esc(&task.text)) } else { String::new() };
            let _ = write!(
                t,
                "<details class=\"pin hwpin\"><summary><span class=\"tag\" style=\"{}\">{}</span> {subj}{}</summary>{full}{open}</details>",
                kc(*i),
                esc(&children[*i].display),
                esc(&short)
            );
        }
        t.push_str("</div></details>");
        husk.push((Some(next_day), format!("{} {}", short_wd(next_day), next_day.day()), t));
    }
    let hits: Vec<&Item> = reports
        .iter()
        .flat_map(|r| r.messages.iter())
        .chain(shared.messages.iter())
        .chain(shared.posts.iter())
        .filter(|i| i.hit)
        .collect();
    // Fremhævede opslag/beskeder samles i én fold-ud; hver kan foldes ud til hele teksten.
    let pins = if hits.is_empty() {
        String::new()
    } else {
        let mut p = format!(
            "<li class=\"pins\"><span class=\"when\">📌</span><details><summary><b>Fremhævede opslag og beskeder ({})</b></summary><div class=\"pinlist\">",
            hits.len()
        );
        for it in &hits {
            let _ = write!(
                p,
                "<details class=\"pin\"><summary>{} <span class=\"muted small\">· {}</span></summary><div class=\"pre\">{}</div></details>",
                esc(&it.title),
                esc(&it.date),
                esc(&it.text)
            );
        }
        p.push_str("</div></details></li>");
        p
    };
    // Datoer først (stabil sortering bevarer rækkefølgen inden for en dag), 📌 sidst.
    husk.sort_by_key(|(d, _, _)| d.unwrap_or(NaiveDate::MAX));
    h.push_str("<div class=\"card husk\"><h2>Husk</h2>");
    if husk.is_empty() && pins.is_empty() {
        h.push_str("<div class=\"empty\">Intet særligt de næste dage.</div>");
    } else {
        h.push_str("<ul>");
        for (_, w, t) in &husk {
            let _ = write!(h, "<li><span class=\"when\">{}</span><span>{t}</span></li>", esc(w));
        }
        h.push_str(&pins);
        h.push_str("</ul>");
    }
    h.push_str("</div>");

    // -- Dagsnavigation (mobil) ------------------------------------------------
    h.push_str("<nav class=\"daynav\">");
    for d in days {
        let cls = if *d == today { " class=\"today\"" } else { "" };
        let _ = write!(h, "<a href=\"#d{}\"{cls}>{} {}</a>", d.format("%Y%m%d"), short_wd(*d), d.day());
    }
    h.push_str("</nav>");

    // -- Uge -------------------------------------------------------------------
    let _ = write!(h, "<main class=\"week\" style=\"--n:{}\">", days.len());
    for d in days {
        let cls = if *d == today { "card day today" } else { "card day" };
        let _ = write!(
            h,
            "<section class=\"{cls}\" id=\"d{}\"><div class=\"dayhead\"><h3>{}</h3><span class=\"muted small\">{}</span>",
            d.format("%Y%m%d"),
            weekday_da(*d),
            day_label(*d)
        );
        if let Some(b) = rel_badge(*d, days) {
            let _ = write!(h, "<span class=\"badge\">{b}</span>");
        }
        h.push_str("</div>");
        for e in shared.events.get(d).into_iter().flatten().filter(|e| !e.is_lesson) {
            let _ = write!(h, "<div class=\"evt\">📅 <b>{}</b> · {}{}</div>", esc(&e.title), esc(&e.time), kind_suffix(&e.kind));
        }
        for (i, (c, r)) in children.iter().zip(reports).enumerate() {
            let evs = r.events.get(d).map(|v| v.as_slice()).unwrap_or_default();
            let lessons: Vec<&EventItem> = evs.iter().filter(|e| e.is_lesson).collect();
            let specials: Vec<&EventItem> = evs.iter().filter(|e| !e.is_lesson).collect();
            let span = match (lessons.first(), lessons.iter().map(|e| e.end.as_str()).max()) {
                (Some(f), Some(l)) if !f.start.is_empty() => format!("{}–{}", f.start, l),
                _ => String::new(),
            };
            let _ = write!(
                h,
                "<div class=\"kid\" style=\"{}\"><div class=\"kidhead\"><i class=\"dot\"></i>{}<span class=\"muted\">{}</span></div>",
                kc(i),
                esc(&c.display),
                if span.is_empty() { String::new() } else { format!("🕗 {span}") }
            );
            if lessons.iter().any(|e| is_pe(&e.title)) {
                h.push_str("<div class=\"evt\">👟 <b>Husk idrætstøj</b></div>");
            }
            for e in &specials {
                let _ = write!(h, "<div class=\"evt\">📅 <b>{}</b> · {}{}</div>", esc(&e.title), esc(&e.time), kind_suffix(&e.kind));
            }
            // Intet bestilt = madpakke; det ved familien godt, så der vises kun bestilt mad.
            if let Some(Some(m)) = r.meals.get(d) {
                let _ = write!(h, "<div class=\"line\"><span class=\"ic\">🍽️</span><span>{}</span></div>", esc(m));
            }
            if let Some(tasks) = r.homework.get(d).filter(|t| !t.is_empty()) {
                let link = cfg.ugeplan.as_ref().map(|u| ugeplan_link(&u.link_url, *d));
                let open = link
                    .as_deref()
                    .map(|l| format!("<a class=\"open\" href=\"{}\" target=\"_blank\" rel=\"noopener\">Se i ugeplanen ↗</a>", esc(l)))
                    .unwrap_or_default();
                h.push_str("<ul class=\"hw\">");
                for t in tasks {
                    let subj = t.subject.as_deref().map(|s| format!("<span class=\"subj\">{}</span>", esc(s))).unwrap_or_default();
                    // Altid sammenfoldet; linket vises kun når lektien er foldet ud.
                    let (short, more) = teaser(&t.text, 60);
                    let full = if more { format!("<div class=\"pre\">{}</div>", esc(&t.text)) } else { String::new() };
                    let _ = write!(
                        h,
                        "<li><details class=\"hwd\"><summary>📚 {subj}{}</summary>{full}{open}</details></li>",
                        esc(&short)
                    );
                }
                h.push_str("</ul>");
            }
            if !lessons.is_empty() {
                let _ = write!(h, "<details><summary>Skema · {} lektioner</summary><div class=\"chips\">", lessons.len());
                for e in &lessons {
                    let _ = write!(h, "<span class=\"chip\"><b>{}</b>{}</span>", esc(&e.start), esc(&e.title));
                }
                h.push_str("</div></details>");
            } else if specials.is_empty() {
                h.push_str("<div class=\"empty\">Intet i kalenderen</div>");
            }
            h.push_str("</div>");
        }
        h.push_str("</section>");
    }
    h.push_str("</main>");

    // -- Beskeder, opslag, ugenoter -------------------------------------------
    h.push_str("<div class=\"more\">");
    let mut msgs: Vec<(Option<usize>, &Item)> = Vec::new();
    for (i, r) in reports.iter().enumerate() {
        msgs.extend(r.messages.iter().map(|m| (Some(i), m)));
    }
    msgs.extend(shared.messages.iter().map(|m| (None, m)));
    msgs.sort_by(|a, b| b.1.hit.cmp(&a.1.hit).then(b.1.date.cmp(&a.1.date)));
    render_items(&mut h, "Beskeder", &msgs, children);
    let mut posts: Vec<(Option<usize>, &Item)> = shared.posts.iter().map(|p| (None, p)).collect();
    posts.sort_by(|a, b| b.1.hit.cmp(&a.1.hit).then(b.1.date.cmp(&a.1.date)));
    render_items(&mut h, "Opslag", &posts, children);
    let notes: Vec<(usize, &(String, String))> =
        reports.iter().enumerate().flat_map(|(i, r)| r.ugeplan.iter().map(move |u| (i, u))).collect();
    if !notes.is_empty() {
        let _ = write!(h, "<div class=\"card\"><details><summary><b>Ugeplan-noter ({})</b></summary>", notes.len());
        for (i, (week, text)) in notes {
            let _ = write!(
                h,
                "<div class=\"item\" style=\"{}\"><span class=\"tag\">{}</span> <span class=\"muted small\">{}</span><div class=\"pre\">{}</div></div>",
                kc(i),
                esc(&children[i].display),
                esc(week),
                esc(text)
            );
        }
        h.push_str("</details></div>");
    }
    // Marker den dag, man ser på, i dagsnavigationen (ikke kun "i dag").
    h.push_str(r#"<script>(function(){var nav=document.querySelector('.daynav');if(!nav)return;var links=[].slice.call(nav.querySelectorAll('a'));var secs=links.map(function(a){return document.getElementById(a.getAttribute('href').slice(1))});var lock=0;function mark(i){links.forEach(function(a,j){a.classList.toggle('on',j===i)});var a=links[i];if(a&&a.scrollIntoView)nav.scrollTo({left:a.offsetLeft-nav.clientWidth/2+a.clientWidth/2,behavior:'smooth'})}function spy(){if(Date.now()<lock)return;var y=nav.getBoundingClientRect().bottom+8,cur=0;secs.forEach(function(s,i){if(s&&s.getBoundingClientRect().top<=y)cur=i});if(window.innerHeight+window.scrollY>=document.body.scrollHeight-2){var last=-1;secs.forEach(function(s,i){if(s&&s.getBoundingClientRect().top<window.innerHeight)last=Math.max(last,i)});if(last>cur&&secs[cur]&&secs[cur].getBoundingClientRect().bottom<y+40)cur=last}mark(cur)}links.forEach(function(a,i){a.addEventListener('click',function(){lock=Date.now()+800;mark(i)})});window.addEventListener('scroll',spy,{passive:true});spy()})();</script>"#);
    h.push_str("</div></div></body></html>");
    h
}

fn render_items(h: &mut String, heading: &str, items: &[(Option<usize>, &Item)], children: &[Child]) {
    let _ = write!(h, "<div class=\"card\"><details><summary><b>{heading} ({})</b></summary>", items.len());
    if items.is_empty() {
        h.push_str("<div class=\"empty\">Intet nyt</div>");
    }
    for (who, it) in items {
        let cls = if it.hit { "item hit" } else { "item" };
        let tag = who
            .map(|i| format!("<span class=\"tag\" style=\"--kc:var(--k{})\">{}</span> ", i % 4, esc(&children[i].display)))
            .unwrap_or_default();
        let _ = write!(
            h,
            "<div class=\"{cls}\">{tag}<b>{}</b> <span class=\"muted small\">· {}</span><details><summary>Vis tekst</summary><div class=\"pre\">{}</div></details></div>",
            esc(&it.title),
            esc(&it.date),
            esc(&it.text)
        );
    }
    h.push_str("</details></div>");
}

/// Opdigtede data til `--demo` og tests. Ingen rigtige personer.
fn demo_data(days: &[NaiveDate]) -> (Vec<Child>, Vec<ChildReport>, ChildReport, OverviewConfig) {
    let kids = vec![
        Child { first_name: "Alma".into(), display: "Alma".into(), inst_profile_id: Some(1), user_id: None },
        Child { first_name: "Bo".into(), display: "Bo".into(), inst_profile_id: Some(2), user_id: None },
    ];
    let subjects = [["Dansk", "Matematik", "Engelsk", "Natur/teknik", "Idræt", "Musik"], ["Dansk", "Matematik", "Billedkunst", "Dansk", "Historie", "Idræt"]];
    let times = [("08:00", "08:45"), ("08:45", "09:30"), ("10:00", "10:45"), ("10:45", "11:30"), ("12:15", "13:00"), ("13:00", "13:45")];
    let meals = ["Lasagne med salat", "Kyllingesuppe", "Fiskefrikadeller", "Pasta bolognese", "Grøntsagstærte"];
    let mut reports = vec![ChildReport::default(), ChildReport::default()];
    for (k, r) in reports.iter_mut().enumerate() {
        for (n, d) in days.iter().enumerate() {
            let count = if k == 1 && n % 2 == 0 { 5 } else { 6 };
            for (j, (s, e)) in times.iter().take(count).enumerate() {
                r.events.entry(*d).or_default().push(EventItem {
                    time: format!("{s}–{e}"),
                    start: s.to_string(),
                    end: e.to_string(),
                    title: subjects[k][(j + n) % 6].into(),
                    kind: "Lektion".into(),
                    is_lesson: true,
                });
            }
            r.meals.insert(*d, if (n + k) % 3 == 2 { None } else { Some(meals[(n + k) % 5].into()) });
        }
    }
    let ev = |t: &str, s: &str, e: &str| EventItem { time: format!("{s}–{e}"), start: s.into(), end: e.into(), title: t.into(), kind: "Tur".into(), is_lesson: false };
    if let Some(d) = days.get(1) {
        reports[0].events.entry(*d).or_default().push(ev("Tur til skoven – husk gummistøvler", "09:00", "13:00"));
    }
    if let Some(d) = days.get(3) {
        reports[1].events.entry(*d).or_default().push(ev("Klassens time: juleklip", "12:15", "13:45"));
    }
    let task = |s: &str, t: &str| Task { subject: Some(s.into()), text: t.into() };
    if let Some(d) = days.first() {
        reports[1].homework.entry(*d).or_default().push(task("Bibliotek", "Husk at aflevere bøger, så du kan låne nye."));
    }
    if let Some(d) = days.get(1) {
        reports[0].homework.entry(*d).or_default().push(task("Dansk", "Læs kapitel 3 i 'Skattejagten' og skriv 3 spørgsmål til teksten.\nHusk at medbringe bogen.\nVi taler om kapitlet fredag."));
        reports[1].homework.entry(*d).or_default().push(task("Matematik", "Side 42, opgave 1–6"));
    }
    if let Some(d) = days.get(2) {
        reports[0].homework.entry(*d).or_default().push(task("Engelsk", "Øv gloser: animals"));
    }
    reports[0].ugeplan.push(("2026-W51 · Ugens noter".into(), "Vi arbejder med eventyr i dansk.\nHusk idrætstøj tirsdag.".into()));
    reports[1].messages.push(Item { date: days[0].to_string(), title: "Forældremøde i januar".into(), text: "Vi mødes i klassen kl. 17.".into(), hit: false });
    let mut shared = ChildReport::default();
    if let Some(d) = days.get(4) {
        shared.events.entry(*d).or_default().push(ev("Juleklippedag for hele skolen", "08:00", "12:00"));
    }
    shared.posts.push(Item { date: days[0].to_string(), title: "Udflugt til zoologisk have".into(), text: "Husk madpakke og drikkedunk.".into(), hit: true });
    shared.posts.push(Item { date: days[0].to_string(), title: "Nyt fra SFO".into(), text: "SFO holder åbent hele juleferien.".into(), hit: false });
    let cfg = OverviewConfig {
        skolemad: Some(SkolemadConfig { widget_id: "demo".into(), api_url: "demo".into() }),
        ugeplan: Some(UgeplanConfig { widget_id: "demo".into(), api_url: "demo".into(), link_url: default_ugeplan_link() }),
        ..Default::default()
    };
    (kids, reports, shared, cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn school_days_skip_weekend() {
        // 2026-12-10 er en torsdag
        let d = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let v = school_days(d, 5);
        let s: Vec<String> = v.iter().map(|d| d.to_string()).collect();
        assert_eq!(s, ["2026-12-10", "2026-12-11", "2026-12-14", "2026-12-15", "2026-12-16"]);
    }

    #[test]
    fn iso_week_format() {
        assert_eq!(iso_week(NaiveDate::from_ymd_opt(2027, 1, 1).unwrap()), "2026-W53");
    }

    #[test]
    fn meals_parse() {
        let v = serde_json::json!({"Wallets":[{"Name":"Anna Test","Dates":{"2026-12-14T00:00:00":["Lasagne"],"2026-12-15T00:00:00":[]}}]});
        let p = parse_meals(&v);
        assert_eq!(p[0].0, "Anna Test");
        let d = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        assert_eq!(p[0].1[&d].as_deref(), Some("Lasagne"));
        assert_eq!(p[0].1[&(d + Duration::days(1))], None);
    }

    #[test]
    fn meebook_parse() {
        let v = serde_json::json!([{"id":1,"name":"Anna Test Testesen","unilogin":"x","weekPlan":[
            {"date":"mandag 14. dec.","tasks":[{"id":1,"type":"comment","group":"3A","pill":"Dansk","content":"<p>Læs s. 4</p>"}]},
            {"date":"tirsdag 15. dec.","tasks":[]}
        ]}]);
        let p = parse_meebook_days(&v);
        assert_eq!(p[0].0, "Anna Test Testesen");
        assert_eq!(p[0].1.len(), 1);
        assert_eq!(p[0].1[0].1[0].subject.as_deref(), Some("Dansk"));
        assert_eq!(p[0].1[0].1[0].text, "Læs s. 4");
        let monday = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        assert_eq!(meebook_label_to_date("mandag 14. dec.", monday), Some(monday));
        assert_eq!(meebook_label_to_date("fredag 18. dec.", monday), Some(monday + Duration::days(4)));
        assert_eq!(meebook_label_to_date("Ugens noter", monday), None);
    }

    #[test]
    fn child_match_uses_first_word_on_both_sides() {
        let kids = vec![Child { first_name: "Anna Marie".into(), display: "Anna".into(), inst_profile_id: None, user_id: None }];
        assert_eq!(child_index_by_name(&kids, "Anna Marie Testesen"), Some(0));
        assert_eq!(child_index_by_name(&kids, "Bo Test"), None);
    }

    #[test]
    fn html_text_and_escape() {
        assert_eq!(html_to_text("<p>Læs s. 4</p><ul><li>Matematik</li></ul>"), "Læs s. 4\n• Matematik");
        assert_eq!(html_to_text("Kl. 8.00<br class=\"x\">Juleopgaver<BR/>Kl. 8.10"), "Kl. 8.00\nJuleopgaver\nKl. 8.10");
        assert_eq!(esc("<b>&"), "&lt;b&gt;&amp;");
    }

    #[test]
    fn pe_detection() {
        assert!(is_pe("IDR"));
        assert!(is_pe("IDR 2.A"));
        assert!(is_pe("Idræt"));
        assert!(!is_pe("BHK"));
        assert!(!is_pe("Idrissa"));
    }

    #[test]
    fn danish_time_and_dst() {
        // Vinter: UTC+1
        assert_eq!(to_dk("2026-12-11T07:00:00+00:00").unwrap().format("%H:%M").to_string(), "08:00");
        assert_eq!(to_dk("2026-12-11T07:00:00Z").unwrap().format("%H:%M").to_string(), "08:00");
        // Sommer: UTC+2
        assert_eq!(to_dk("2026-06-01T07:00:00+00:00").unwrap().format("%H:%M").to_string(), "09:00");
        // Uden offset: allerede lokal tid
        assert_eq!(to_dk("2026-12-11T08:00:00").unwrap().format("%H:%M").to_string(), "08:00");
        // Sent UTC-tidspunkt rykker til næste dato
        assert_eq!(parse_date("2026-12-10T23:30:00+00:00"), NaiveDate::from_ymd_opt(2026, 12, 11));
        // Skift: sidste søndag i marts 2026 = 29/3
        assert_eq!(to_dk("2026-03-29T00:59:00Z").unwrap().format("%H:%M").to_string(), "01:59");
        assert_eq!(to_dk("2026-03-29T01:00:00Z").unwrap().format("%H:%M").to_string(), "03:00");
    }

    #[test]
    fn render_smoke() {
        let d = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        let days = school_days(d, 5);
        let (kids, reports, shared, cfg) = demo_data(&days);
        let html = render_html(&kids, &reports, &shared, &days, &["Test <x>".into()], &cfg);
        assert!(html.contains("Mandag"));
        assert!(html.contains("Husk"));
        assert!(html.contains("Husk idrætstøj"));
        assert!(!html.contains("Madpakke"));
        assert!(html.contains("Lasagne"));
        assert!(html.contains("Test &lt;x&gt;"));
        assert!(html.contains("Tur til skoven"));
        assert!(html.contains("Fremhævede opslag og beskeder (1)"));
        assert!(html.contains("Ugeplan til "));
        assert!(html.contains("Husk madpakke og drikkedunk."));
        // "Se i ugeplanen" må kun stå inde i en sammenfoldet lektie.
        let links = html.matches("Se i ugeplanen").count();
        assert!(links > 0);
        assert_eq!(links, html.matches("<details class=\"hwd\">").count() + html.matches("<details class=\"pin hwpin\">").count());
    }

    #[test]
    fn teaser_and_link() {
        assert_eq!(teaser("Side 42", 60), ("Side 42".to_string(), false));
        assert_eq!(teaser("Linje 1\nLinje 2", 60), ("Linje 1".to_string(), true));
        let (t, more) = teaser(&"a".repeat(70), 60);
        assert!(more && t.ends_with('…') && t.chars().count() == 61);
        let d = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        assert_eq!(ugeplan_link("https://x/?d={date}&w={week}", d), "https://x/?d=2026-12-14&w=2026-W51");
    }

    #[test]
    fn keywords_case_insensitive() {
        assert!(matches_keywords("Vi skal på TUR i morgen", &["tur".into()]));
        assert!(!matches_keywords("Ingenting", &["tur".into()]));
    }
}
