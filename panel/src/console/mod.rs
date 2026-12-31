mod copy_panel;
mod invite_user;
mod reset_user;
mod show_setup_code;

use laravel::prelude::*;
use laravel::schedule::{self, Schedule};

use crate::actions;

/// How long a task can stop its next runs when the program was killed in the middle of it.
const LONGEST_MINUTES: i32 = 15;

#[schedule::tasks]
fn schedule(schedule: &mut Schedule) {
    schedule
        .call(actions::check_problems)
        .name("check-problems")
        .every_five_minutes()
        .without_overlapping_for(LONGEST_MINUTES.minutes());
    schedule
        .call(actions::copy_panel)
        .name("copy-panel")
        .hourly()
        .without_overlapping_for(LONGEST_MINUTES.minutes());
}
