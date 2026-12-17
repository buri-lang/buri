//! **A page reads an instant in the browser's own time zone
//! (buri-lang/buri#691).**
//!
//! Each test sets the time zone, then opens [`PAGE`] in happy-dom. The page
//! shows 2026-01-15T12:00Z and 2026-07-15T12:00Z as local times, so a zone that
//! moves its clocks between the two shows two offsets.

use super::pages::drive_from;

const PAGE: &str = r#"from "core/date" import * as date;
from "core/str" import * as str;
from "core/time" import { Instant };
from "platform/effect" import { Allocator, Ui };
from "ui/node" import * as ui;
from "web" import { WebHost };
from "web/timezone" import * as timezone;
from "web/timezone" import { TimeZone };

export fn main(host: WebHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Ui: host.ui,
        TimeZone: host.timeZone,
    };
    let winter = date.formatZoned(ctx, timezone.local(ctx, Instant(1_768_478_400_000)));
    let summer = date.formatZoned(ctx, timezone.local(ctx, Instant(1_784_116_800_000)));
    ui.mount(ctx, ui.text({ content: .Const(str.format(ctx, "${winter} ${summer}")) }), [])
}
"#;

const READ: &str = "console.log(body.textContent);";

#[test]
fn new_york_moves_its_clocks_between_winter_and_summer() {
    let printed = drive_from(
        "time-zone-new-york",
        PAGE,
        "process.env.TZ = \"America/New_York\";",
        READ,
    );
    assert_eq!(
        printed,
        "2026-01-15T07:00:00.000-05:00 2026-07-15T08:00:00.000-04:00\n"
    );
}

#[test]
fn kolkata_is_half_an_hour_off_the_hour_all_year() {
    let printed = drive_from(
        "time-zone-kolkata",
        PAGE,
        "process.env.TZ = \"Asia/Kolkata\";",
        READ,
    );
    assert_eq!(
        printed,
        "2026-01-15T17:30:00.000+05:30 2026-07-15T17:30:00.000+05:30\n"
    );
}
