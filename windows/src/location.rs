//! Where this computer is, for the pages that the user lets know it. Windows finds it out with its own
//! location service, as for any other program, and only for as long as a page watches: WebKit says
//! when. Nobody else is asked. On Linux WebKitGTK does this with GeoClue.
use crate::webkit::asks::{self, Position};
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::time::Duration;
use windows::Devices::Geolocation::{
    GeolocationAccessStatus, Geolocator, Geoposition, PositionAccuracy, PositionChangedEventArgs, PositionStatus, StatusChangedEventArgs,
};
use windows::Foundation::{IReference, TypedEventHandler};
use windows::core::Result;

/// From 1601, where Windows starts to count, to 1970.
const SECONDS_BEFORE: f64 = 11_644_473_600.0;
/// How long Windows may look for the place. By itself it may never say that it does not find it, and
/// a page would wait for ever.
const TO_FIND: Duration = Duration::from_secs(30);
/// How old a place may be that Windows knows already.
const STILL_TRUE: Duration = Duration::from_secs(60);

struct Watch {
    locator: Geolocator,
    moved: i64,
    state: i64,
}

thread_local! {
    static WATCH: RefCell<Option<Watch>> = const { RefCell::new(None) };
    /// One more with every start and end, so that late news of a watch that is over is known as such.
    static ROUND: Cell<u32> = const { Cell::new(0) };
    /// What pages were told last in this round: a place, or that nobody can say.
    static TOLD: Cell<Option<bool>> = const { Cell::new(None) };
}

pub fn attach() {
    asks::on_watched(|watched| match watched {
        Some(precise) => start(precise),
        None => stop(),
    });
}

/// Another page is about to be let know it. WebKit tells a site that joins the others nothing until there
/// is news, and a computer that stays where it is has none.
pub fn joined() {
    if asks::watched().is_none() {
        return; // It is the first one, and will be told.
    }
    glib::timeout_add_local_once(Duration::from_millis(500), || {
        let failed = TOLD.take() == Some(false);
        if WATCH.with_borrow(Option::is_some) {
            ask(ROUND.get());
        } else if failed {
            tell(None);
        }
    });
}

fn start(precise: bool) {
    stop();
    let round = ROUND.get();
    // Windows may ask the user whether this program may know it. It forgets a question that nobody holds on to.
    let asked = Geolocator::RequestAccessAsync().and_then(|question| {
        let held = question.clone();
        question.when(move |answer| {
            let _held = held;
            let denied = answer == Ok(GeolocationAccessStatus::Denied);
            later(round, move || if denied { tell(None) } else { begin(round, precise) });
        })
    });
    if asked.is_err() {
        later(round, move || begin(round, precise));
    }
}

fn stop() {
    ROUND.set(ROUND.get().wrapping_add(1));
    TOLD.set(None);
    if let Some(watch) = WATCH.take() {
        let _ = watch.locator.RemovePositionChanged(watch.moved);
        let _ = watch.locator.RemoveStatusChanged(watch.state);
    }
}

/// On the main thread, if that round still goes on by then. Windows answers on threads of its own.
fn later(round: u32, act: impl FnOnce() + Send + 'static) {
    glib::idle_add_once(move || {
        if ROUND.get() == round {
            act();
        }
    });
}

fn begin(round: u32, precise: bool) {
    match watch(round, precise) {
        Ok(watch) => {
            WATCH.set(Some(watch));
            ask(round);
        }
        Err(why) => {
            eprintln!("Windows does not look for the place: {why}");
            tell(None);
        }
    }
}

fn watch(round: u32, precise: bool) -> Result<Watch> {
    let locator = Geolocator::new()?;
    locator.SetDesiredAccuracy(if precise { PositionAccuracy::High } else { PositionAccuracy::Default })?;
    let moved = locator.PositionChanged(&TypedEventHandler::<Geolocator, PositionChangedEventArgs>::new(move |_, change| {
        let position = read(&change.ok()?.Position()?)?;
        later(round, move || tell(Some(position)));
        Ok(())
    }))?;
    let state = locator.StatusChanged(&TypedEventHandler::<Geolocator, StatusChangedEventArgs>::new(move |_, change| {
        // Switched off in Windows' settings, or this Windows has no such service.
        if [PositionStatus::Disabled, PositionStatus::NotAvailable].contains(&change.ok()?.Status()?) {
            later(round, || tell(None));
        }
        Ok(())
    }))?;
    Ok(Watch { locator, moved, state })
}

/// Asks for the place as it is now. The watch only hears of changes.
fn ask(round: u32) {
    let asked = WATCH.with_borrow(|watch| watch.as_ref().map(|watch| watch.locator.GetGeopositionAsyncWithAgeAndTimeout(STILL_TRUE.into(), TO_FIND.into())));
    let Some(asked) = asked else { return };
    let heard = asked.and_then(|question| {
        let held = question.clone();
        question.when(move |place| {
            let _held = held;
            let position = place.and_then(|place| read(&place)).ok();
            later(round, move || {
                // The watch may have found it meanwhile.
                if position.is_some() || TOLD.get().is_none() {
                    tell(position);
                }
            });
        })
    });
    if heard.is_err() {
        tell(None);
    }
}

fn tell(position: Option<Position>) {
    // Once is enough: a page takes every failure for one more.
    if TOLD.replace(Some(position.is_some())) == Some(false) && position.is_none() {
        return;
    }
    asks::located(position);
}

fn read(place: &Geoposition) -> Result<Position> {
    let found = place.Coordinate()?;
    let point = found.Point()?.Position()?;
    let known = |value: Result<IReference<f64>>| value.and_then(|value| value.Value()).ok().filter(|value| value.is_finite());
    Ok(Position {
        at: found.Timestamp()?.UniversalTime as f64 / 1e7 - SECONDS_BEFORE,
        latitude: point.Latitude,
        longitude: point.Longitude,
        accuracy: found.Accuracy()?,
        altitude: known(found.Altitude()),
        altitude_accuracy: known(found.AltitudeAccuracy()),
        heading: known(found.Heading()),
        speed: known(found.Speed()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs no page and no WebKit. Says whether Windows knows, and not where: that is nobody's business.
    /// usage: cargo test -- --ignored --nocapture windows_says_where_this_computer_is
    #[test]
    #[ignore]
    fn windows_says_where_this_computer_is() {
        let start_of_test = std::time::Instant::now();
        let context = glib::MainContext::default();
        start(false);
        while TOLD.get().is_none() {
            // Windows may ask its user first, which takes as long as it takes.
            if start_of_test.elapsed() > Duration::from_secs(20) && WATCH.with_borrow(Option::is_none) {
                println!("ok: Windows has not said whether this program may know the place, after {:?}", start_of_test.elapsed());
                break;
            }
            assert!(start_of_test.elapsed() < Duration::from_secs(70), "Windows lets this program look for the place, and neither finds it nor says that it does not");
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(20));
        }
        if let Some(known) = TOLD.get() {
            println!("ok: {} after {:?}", if known { "it knows the place" } else { "it does not know the place, or may not say" }, start_of_test.elapsed());
        }
        let round = ROUND.get();
        stop();
        assert!(WATCH.with_borrow(Option::is_none) && ROUND.get() != round && TOLD.get().is_none());
        println!("windows_says_where_this_computer_is passed");
    }
}
