//! Registration order. The TypeScript app registered actions, rules, cues, buttons, schemas and job handlers as a
//! side effect of importing each module; the first matching rule wins, so the order is behaviour. This list is the
//! module evaluation order recorded from the running TypeScript app (parity/fixtures/registry.json, evalOrder).
//! Generated; edit only together with that fixture.

/// Every module's `register()`, in TypeScript evaluation order. Idempotent: a second call does nothing.
pub fn register_all() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        crate::base::health::register(); // src/core/health.ts
        crate::modules::followup::register(); // src/modules/followup.ts
        crate::modules::reminders::register(); // src/modules/reminders.ts
        crate::modules::calendar::register(); // src/modules/calendar.ts
        crate::modules::medications::register(); // src/modules/medications.ts
        crate::modules::classes::register(); // src/modules/classes.ts
        crate::modules::trips::register(); // src/modules/trips.ts
        crate::modules::life::register(); // src/modules/life.ts
        crate::modules::hackathons::register(); // src/modules/hackathons.ts
        crate::modules::trading::register(); // src/modules/trading.ts
        crate::modules::digest::register(); // src/modules/digest.ts
        crate::modules::prices::register(); // src/modules/prices.ts
        crate::modules::jobs::register(); // src/modules/jobs.ts
        crate::modules::launches::register(); // src/modules/launches.ts
        crate::modules::bills::register(); // src/modules/bills.ts
        crate::modules::scout::register(); // src/modules/scout.ts
        crate::modules::extras::register(); // src/modules/extras.ts
        crate::modules::cycle::register(); // src/modules/cycle.ts
        crate::modules::measures::register(); // src/modules/measures.ts
        crate::modules::emaillink::register(); // src/modules/emaillink.ts
        crate::modules::senses::register(); // src/modules/senses.ts
        crate::intent::persona::register(); // src/intent/persona.ts
        crate::modules::fun::register(); // src/modules/fun.ts
        crate::modules::calm::register(); // src/modules/calm.ts
        crate::modules::appinfo::register(); // src/modules/appinfo.ts
        crate::modules::planner::register(); // src/modules/planner.ts
        crate::modules::research::register(); // src/modules/research.ts
        crate::modules::chatstyle::register(); // src/modules/chatstyle.ts
        crate::modules::pip::register(); // src/modules/pip.ts
        crate::modules::account::register(); // src/modules/account.ts
        crate::modules::identity::register(); // src/modules/identity.ts
        crate::modules::limits::register(); // src/modules/limits.ts
        crate::modules::recap::register(); // src/modules/recap.ts
        crate::pollers::hackathons::register(); // src/pollers/hackathons.ts
        crate::telegram::group::register(); // src/telegram/group.ts
        crate::intent::route::register(); // src/intent/route.ts
        crate::base::auth::register(); // src/core/auth.ts
        crate::base::webpush::register(); // src/core/webpush.ts
        crate::base::webapp::register(); // src/core/webapp.ts
        crate::modules::features::safety::shared::register(); // src/modules/features/safety/shared.ts
        crate::modules::features::creative::shared::register(); // src/modules/features/creative/shared.ts
        crate::modules::features::creative::chains::register(); // src/modules/features/creative/chains.ts
        crate::modules::features::creative::drops::register(); // src/modules/features/creative/drops.ts
        crate::modules::features::tech::shared::register(); // src/modules/features/tech/shared.ts
        crate::modules::features::creative::nft::register(); // src/modules/features/creative/nft.ts
        crate::modules::features::money::common::register(); // src/modules/features/money/common.ts
        crate::modules::features::creative::work::register(); // src/modules/features/creative/work.ts
        crate::modules::features::creative::release::register(); // src/modules/features/creative/release.ts
        crate::modules::features::creative::ideas::register(); // src/modules/features/creative/ideas.ts
        crate::modules::features::creative::index::register(); // src/modules/features/creative/index.ts
        crate::modules::features::home::util::register(); // src/modules/features/home/util.ts
        crate::modules::features::home::outages::register(); // src/modules/features/home/outages.ts
        crate::modules::features::home::utilities::register(); // src/modules/features/home/utilities.ts
        crate::modules::features::home::upkeep::register(); // src/modules/features/home/upkeep.ts
        crate::modules::features::home::sports::register(); // src/modules/features/home/sports.ts
        crate::modules::features::home::faith::register(); // src/modules/features/home/faith.ts
        crate::modules::features::home::holidays::register(); // src/modules/features/home/holidays.ts
        crate::modules::features::home::flights::register(); // src/modules/features/home/flights.ts
        crate::modules::features::home::wrapped::register(); // src/modules/features/home/wrapped.ts
        crate::modules::features::home::index::register(); // src/modules/features/home/index.ts
        crate::modules::features::money::people::register(); // src/modules/features/money/people.ts
        crate::modules::features::money::paperwork::register(); // src/modules/features/money/paperwork.ts
        crate::modules::features::money::recurring::register(); // src/modules/features/money/recurring.ts
        crate::modules::features::money::spending::register(); // src/modules/features/money/spending.ts
        crate::modules::features::money::index::register(); // src/modules/features/money/index.ts
        crate::modules::features::safety::scam::register(); // src/modules/features/safety/scam.ts
        crate::modules::features::safety::checkin::register(); // src/modules/features/safety/checkin.ts
        crate::modules::features::safety::lockscreen::register(); // src/modules/features/safety/lockscreen.ts
        crate::modules::features::safety::card::register(); // src/modules/features/safety/card.ts
        crate::modules::features::safety::legacy::register(); // src/modules/features/safety/legacy.ts
        crate::modules::features::safety::pdf::register(); // src/modules/features/safety/pdf.ts
        crate::modules::features::safety::incident::register(); // src/modules/features/safety/incident.ts
        crate::modules::features::safety::index::register(); // src/modules/features/safety/index.ts
        crate::modules::features::tech::watch::register(); // src/modules/features/tech/watch.ts
        crate::modules::features::tech::devtools::register(); // src/modules/features/tech/devtools.ts
        crate::modules::features::tech::crypto::register(); // src/modules/features/tech/crypto.ts
        crate::modules::features::tech::markets::register(); // src/modules/features/tech/markets.ts
        crate::modules::features::tech::manage::register(); // src/modules/features/tech/manage.ts
        crate::modules::features::tech::index::register(); // src/modules/features/tech/index.ts
        crate::modules::features::wellbeing::shared::register(); // src/modules/features/wellbeing/shared.ts
        crate::modules::features::wellbeing::health::register(); // src/modules/features/wellbeing/health.ts
        crate::modules::features::wellbeing::mind::register(); // src/modules/features/wellbeing/mind.ts
        crate::modules::features::wellbeing::people::register(); // src/modules/features/wellbeing/people.ts
        crate::modules::features::wellbeing::change::register(); // src/modules/features/wellbeing/change.ts
        crate::modules::features::wellbeing::remember::register(); // src/modules/features/wellbeing/remember.ts
        crate::modules::features::wellbeing::lessons::register(); // src/modules/features/wellbeing/lessons.ts
        crate::modules::features::wellbeing::privacy::register(); // src/modules/features/wellbeing/privacy.ts
        crate::modules::features::wellbeing::index::register(); // src/modules/features/wellbeing/index.ts
    });
}

/// (TypeScript file, register fn) in the same order, for the parity tool's per-module checks.
pub const MODULES: &[(&str, fn())] = &[
    ("src/core/health.ts", crate::base::health::register),
    ("src/modules/followup.ts", crate::modules::followup::register),
    ("src/modules/reminders.ts", crate::modules::reminders::register),
    ("src/modules/calendar.ts", crate::modules::calendar::register),
    ("src/modules/medications.ts", crate::modules::medications::register),
    ("src/modules/classes.ts", crate::modules::classes::register),
    ("src/modules/trips.ts", crate::modules::trips::register),
    ("src/modules/life.ts", crate::modules::life::register),
    ("src/modules/hackathons.ts", crate::modules::hackathons::register),
    ("src/modules/trading.ts", crate::modules::trading::register),
    ("src/modules/digest.ts", crate::modules::digest::register),
    ("src/modules/prices.ts", crate::modules::prices::register),
    ("src/modules/jobs.ts", crate::modules::jobs::register),
    ("src/modules/launches.ts", crate::modules::launches::register),
    ("src/modules/bills.ts", crate::modules::bills::register),
    ("src/modules/scout.ts", crate::modules::scout::register),
    ("src/modules/extras.ts", crate::modules::extras::register),
    ("src/modules/cycle.ts", crate::modules::cycle::register),
    ("src/modules/measures.ts", crate::modules::measures::register),
    ("src/modules/emaillink.ts", crate::modules::emaillink::register),
    ("src/modules/senses.ts", crate::modules::senses::register),
    ("src/intent/persona.ts", crate::intent::persona::register),
    ("src/modules/fun.ts", crate::modules::fun::register),
    ("src/modules/calm.ts", crate::modules::calm::register),
    ("src/modules/appinfo.ts", crate::modules::appinfo::register),
    ("src/modules/planner.ts", crate::modules::planner::register),
    ("src/modules/research.ts", crate::modules::research::register),
    ("src/modules/chatstyle.ts", crate::modules::chatstyle::register),
    ("src/modules/pip.ts", crate::modules::pip::register),
    ("src/modules/account.ts", crate::modules::account::register),
    ("src/modules/identity.ts", crate::modules::identity::register),
    ("src/modules/limits.ts", crate::modules::limits::register),
    ("src/modules/recap.ts", crate::modules::recap::register),
    ("src/pollers/hackathons.ts", crate::pollers::hackathons::register),
    ("src/telegram/group.ts", crate::telegram::group::register),
    ("src/intent/route.ts", crate::intent::route::register),
    ("src/core/auth.ts", crate::base::auth::register),
    ("src/core/webpush.ts", crate::base::webpush::register),
    ("src/core/webapp.ts", crate::base::webapp::register),
    ("src/modules/features/safety/shared.ts", crate::modules::features::safety::shared::register),
    ("src/modules/features/creative/shared.ts", crate::modules::features::creative::shared::register),
    ("src/modules/features/creative/chains.ts", crate::modules::features::creative::chains::register),
    ("src/modules/features/creative/drops.ts", crate::modules::features::creative::drops::register),
    ("src/modules/features/tech/shared.ts", crate::modules::features::tech::shared::register),
    ("src/modules/features/creative/nft.ts", crate::modules::features::creative::nft::register),
    ("src/modules/features/money/common.ts", crate::modules::features::money::common::register),
    ("src/modules/features/creative/work.ts", crate::modules::features::creative::work::register),
    ("src/modules/features/creative/release.ts", crate::modules::features::creative::release::register),
    ("src/modules/features/creative/ideas.ts", crate::modules::features::creative::ideas::register),
    ("src/modules/features/creative/index.ts", crate::modules::features::creative::index::register),
    ("src/modules/features/home/util.ts", crate::modules::features::home::util::register),
    ("src/modules/features/home/outages.ts", crate::modules::features::home::outages::register),
    ("src/modules/features/home/utilities.ts", crate::modules::features::home::utilities::register),
    ("src/modules/features/home/upkeep.ts", crate::modules::features::home::upkeep::register),
    ("src/modules/features/home/sports.ts", crate::modules::features::home::sports::register),
    ("src/modules/features/home/faith.ts", crate::modules::features::home::faith::register),
    ("src/modules/features/home/holidays.ts", crate::modules::features::home::holidays::register),
    ("src/modules/features/home/flights.ts", crate::modules::features::home::flights::register),
    ("src/modules/features/home/wrapped.ts", crate::modules::features::home::wrapped::register),
    ("src/modules/features/home/index.ts", crate::modules::features::home::index::register),
    ("src/modules/features/money/people.ts", crate::modules::features::money::people::register),
    ("src/modules/features/money/paperwork.ts", crate::modules::features::money::paperwork::register),
    ("src/modules/features/money/recurring.ts", crate::modules::features::money::recurring::register),
    ("src/modules/features/money/spending.ts", crate::modules::features::money::spending::register),
    ("src/modules/features/money/index.ts", crate::modules::features::money::index::register),
    ("src/modules/features/safety/scam.ts", crate::modules::features::safety::scam::register),
    ("src/modules/features/safety/checkin.ts", crate::modules::features::safety::checkin::register),
    ("src/modules/features/safety/lockscreen.ts", crate::modules::features::safety::lockscreen::register),
    ("src/modules/features/safety/card.ts", crate::modules::features::safety::card::register),
    ("src/modules/features/safety/legacy.ts", crate::modules::features::safety::legacy::register),
    ("src/modules/features/safety/pdf.ts", crate::modules::features::safety::pdf::register),
    ("src/modules/features/safety/incident.ts", crate::modules::features::safety::incident::register),
    ("src/modules/features/safety/index.ts", crate::modules::features::safety::index::register),
    ("src/modules/features/tech/watch.ts", crate::modules::features::tech::watch::register),
    ("src/modules/features/tech/devtools.ts", crate::modules::features::tech::devtools::register),
    ("src/modules/features/tech/crypto.ts", crate::modules::features::tech::crypto::register),
    ("src/modules/features/tech/markets.ts", crate::modules::features::tech::markets::register),
    ("src/modules/features/tech/manage.ts", crate::modules::features::tech::manage::register),
    ("src/modules/features/tech/index.ts", crate::modules::features::tech::index::register),
    ("src/modules/features/wellbeing/shared.ts", crate::modules::features::wellbeing::shared::register),
    ("src/modules/features/wellbeing/health.ts", crate::modules::features::wellbeing::health::register),
    ("src/modules/features/wellbeing/mind.ts", crate::modules::features::wellbeing::mind::register),
    ("src/modules/features/wellbeing/people.ts", crate::modules::features::wellbeing::people::register),
    ("src/modules/features/wellbeing/change.ts", crate::modules::features::wellbeing::change::register),
    ("src/modules/features/wellbeing/remember.ts", crate::modules::features::wellbeing::remember::register),
    ("src/modules/features/wellbeing/lessons.ts", crate::modules::features::wellbeing::lessons::register),
    ("src/modules/features/wellbeing/privacy.ts", crate::modules::features::wellbeing::privacy::register),
    ("src/modules/features/wellbeing/index.ts", crate::modules::features::wellbeing::index::register),
];
