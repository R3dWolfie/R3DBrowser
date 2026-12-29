//! The settings of what one does with a page, with the words of the Linux version.
use crate::browser::Browser;
use crate::settings::Settings;
use adw::prelude::*;
use gtk::glib;
use gtk::glib::clone;
use std::cell::RefCell;
use std::rc::Rc;

/// A switch for one setting, which holds at once.
fn switch(browser: &Rc<Browser>, title: &str, subtitle: &str, get: fn(&Settings) -> bool, set: fn(&mut Settings, bool)) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder().title(title).subtitle(subtitle).use_markup(false).active(get(&browser.settings.borrow())).build();
    row.connect_active_notify(clone!(
        #[weak]
        browser,
        move |row| {
            set(&mut browser.settings.borrow_mut(), row.is_active());
            browser.save_settings();
        }
    ));
    row
}

fn group(page: &adw::PreferencesPage, title: &str, description: &str) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(title).description(description).build();
    page.add(&group);
    group
}

/// A number to set, which holds at once.
fn number(browser: &Rc<Browser>, title: &str, subtitle: &str, (least, most, step): (f64, f64, f64), now: f64, set: fn(&Rc<Browser>, f64)) -> adw::SpinRow {
    let row = adw::SpinRow::with_range(least, most, step);
    row.set_title(title);
    row.set_subtitle(subtitle);
    row.set_value(now);
    row.connect_value_notify(clone!(
        #[weak]
        browser,
        move |row| set(&browser, row.value())
    ));
    row
}

/// A list to choose from. `chosen` gets the place of what was picked.
fn choice(title: &str, names: &[&str], now: usize, chosen: impl Fn(&adw::ComboRow, usize) + 'static) -> adw::ComboRow {
    let row = adw::ComboRow::builder().title(title).use_markup(false).model(&gtk::StringList::new(names)).selected(now as u32).build();
    row.connect_selected_notify(move |row| chosen(row, row.selected() as usize));
    row
}

/// A list of things the user can remove again, such as sites, inside a group. `items` reads what
/// to show, as what is read and the key `remove` is called with; `empty` is said when there is
/// nothing. Returns what shows the list anew, which whoever adds to it keeps: the list lives as
/// long as that.
fn removable(group: &adw::PreferencesGroup, empty: &'static str, items: impl Fn() -> Vec<(String, String)> + 'static, remove: impl Fn(&str) + 'static) -> Rc<dyn Fn()> {
    let rows: Rc<RefCell<Vec<adw::ActionRow>>> = Rc::default();
    let (group, remove) = (group.downgrade(), Rc::new(remove));
    let refresh: Rc<dyn Fn()> = Rc::new_cyclic(|again: &std::rc::Weak<Box<dyn Fn()>>| {
        let again = again.clone();
        Box::new(move || {
            let Some(group) = group.upgrade() else { return };
            rows.take().iter().for_each(|row| group.remove(row));
            let mut shown = Vec::new();
            for (title, key) in items() {
                let row = adw::ActionRow::builder().title(title).use_markup(false).build();
                let button = gtk::Button::builder().icon_name("user-trash-symbolic").tooltip_text("Remove").valign(gtk::Align::Center).css_classes(["flat"]).build();
                let (remove, again) = (remove.clone(), again.clone());
                button.connect_clicked(move |_| {
                    remove(&key);
                    again.upgrade().iter().for_each(|again| again());
                });
                row.add_suffix(&button);
                shown.push(row);
            }
            if shown.is_empty() {
                shown.push(adw::ActionRow::builder().title(empty).sensitive(false).build());
            }
            shown.iter().for_each(|row| group.add(row));
            rows.replace(shown);
        }) as Box<dyn Fn()>
    });
    refresh();
    refresh
}

/// The name of a site in what was typed, which may be a whole address.
fn host_of(text: &str) -> Option<String> {
    let text = text.trim().to_lowercase();
    let name = text.split_once("://").map_or(text.as_str(), |parts| parts.1).split(['/', '?', '#', ':']).next().unwrap_or_default();
    let fits = name.contains('.') && name.split('.').all(|part| !part.is_empty()) && name.chars().all(|letter| letter.is_alphanumeric() || matches!(letter, '.' | '-'));
    fits.then(|| name.to_string())
}

/// Translation and summaries, both with Kagi.
fn kagi(browser: &Rc<Browser>, page: &adw::PreferencesPage) {
    use r3dbrowser_core::translate::{self, languages, name};
    let chosen = browser.settings.borrow().translate_into.clone();
    let translation = group(page, "Translation", "With Kagi Translate, which needs a Kagi account. The free kind is enough.");
    let system = format!("System language ({})", name(translate::target("")));
    let mut names = vec![system.as_str()];
    names.extend(languages().map(|language| language.1));
    let at = languages().position(|language| language.0 == chosen).map_or(0, |at| at + 1);
    translation.add(&choice("Translate pages into", &names, at, clone!(
        #[weak]
        browser,
        move |_, at| {
            let code = at.checked_sub(1).and_then(|at| languages().nth(at)).map_or("", |language| language.0);
            browser.settings.borrow_mut().translate_into = code.into();
            browser.save_settings();
        }
    )));
    translation.add(&switch(browser, "Offer to translate pages", "When the page in front is in another language", |s| s.offer_translation, |s, on| s.offer_translation = on));

    let summaries = group(page, "Summaries", "Summarize with Kagi shows Kagi's summary of a page beside it. It needs a Kagi subscription.");
    let at = usize::from(browser.settings.borrow().summary_key_moments);
    summaries.add(&choice("Summarize pages as", &["A summary", "Key moments"], at, clone!(
        #[weak]
        browser,
        move |_, at| {
            browser.settings.borrow_mut().summary_key_moments = at == 1;
            browser.save_settings();
        }
    )));

    let always = group(page, "Languages Always Translated", "Their pages are translated as they open.");
    let mut names = vec!["Choose a language"];
    names.extend(languages().map(|language| language.1));
    let refresh = Rc::new(RefCell::new(None::<Rc<dyn Fn()>>));
    always.add(&choice("Add a language", &names, 0, clone!(
        #[weak]
        browser,
        #[strong]
        refresh,
        move |add, at| {
            let Some((code, _)) = at.checked_sub(1).and_then(|at| languages().nth(at)) else { return };
            browser.settings.borrow_mut().always_translate.insert(code.into());
            browser.save_settings();
            let again = refresh.borrow().clone();
            again.iter().for_each(|again| again());
            add.set_selected(0);
        }
    )));
    let list = removable(
        &always,
        "No languages yet",
        clone!(
            #[weak]
            browser,
            #[upgrade_or_default]
            move || {
                let mut items: Vec<_> = browser.settings.borrow().always_translate.iter().map(|code| (name(code).to_string(), code.clone())).collect();
                items.sort();
                items
            }
        ),
        clone!(
            #[weak]
            browser,
            move |code| {
                browser.settings.borrow_mut().always_translate.remove(code);
                browser.save_settings();
            }
        ),
    );
    refresh.replace(Some(list));

    let never = group(page, "Sites Never Translated", "No translation is offered on them.");
    let add = adw::EntryRow::builder().title("Add a site, such as lemonde.fr").show_apply_button(true).build();
    never.add(&add);
    let list = removable(
        &never,
        "No sites yet",
        clone!(
            #[weak]
            browser,
            #[upgrade_or_default]
            move || browser.settings.borrow().never_translate.iter().map(|site| (site.clone(), site.clone())).collect()
        ),
        clone!(
            #[weak]
            browser,
            move |site| {
                browser.settings.borrow_mut().never_translate.remove(site);
                browser.save_settings();
            }
        ),
    );
    add.connect_apply(clone!(
        #[weak]
        browser,
        move |add| match host_of(&add.text()) {
            Some(site) => {
                browser.settings.borrow_mut().never_translate.insert(site);
                browser.save_settings();
                list();
                add.set_text("");
            }
            None => drop(crate::settings_window::toast("That is not the name of a site")),
        }
    ));
}

/// Adds them to the page of general settings.
pub fn add(browser: &Rc<Browser>, page: &adw::PreferencesPage) {
    let sizes = r3dbrowser_core::reader::SIZES;
    let reader = group(page, "Reader View", "");
    let now = browser.settings.borrow().reader_text_size.clamp(sizes.0, sizes.1);
    reader.add(&number(browser, "Reader view text size", "In percent. The A− and A+ buttons of reader view change it too", (sizes.0.into(), sizes.1.into(), 10.0), now.into(), |browser, size| {
        browser.set_reader_text_size(size as u32)
    }));
    let pip = group(page, "Picture-in-Picture", "");
    pip.add(&switch(
        browser,
        "Pop out playing videos",
        "A video playing with sound goes on in a small window when you switch to another tab, and comes back when you return",
        |s| s.pip_auto,
        |s, on| s.pip_auto = on,
    ));

    kagi(browser, page);
    let other = group(page, "Other Browsers", "");
    let choices: Vec<&str> = crate::elsewhere::CHOICES.iter().map(|choice| choice.0).collect();
    let chosen = crate::elsewhere::CHOICES.iter().position(|choice| choice.1 == browser.settings.borrow().elsewhere).unwrap_or_default();
    let row = choice("Netflix, calls and other sites for another browser", &choices, chosen, clone!(
        #[weak]
        browser,
        move |_, at| {
            browser.settings.borrow_mut().elsewhere = crate::elsewhere::CHOICES[at].1;
            browser.save_settings();
        }
    ));
    row.set_subtitle("Protected video plays only in browsers with a licence for it, such as Firefox");
    other.add(&row);
    let group = group(
        page,
        "Mouse Gestures",
        "Hold the right mouse button over a page and draw a shape. A right click without moving opens the menu as ever.",
    );
    let gestures = adw::ExpanderRow::builder().title("Mouse gestures").show_enable_switch(true).expanded(true).build();
    gestures.set_enable_expansion(browser.settings.borrow().mouse_gestures);
    gestures.connect_enable_expansion_notify(clone!(
        #[weak]
        browser,
        move |row| {
            browser.settings.borrow_mut().mouse_gestures = row.enables_expansion();
            browser.save_settings();
        }
    ));
    for (shape, gesture) in r3dbrowser_core::gestures::GESTURES {
        let row = adw::ActionRow::builder().title(gesture.label()).build();
        if gesture.action().is_none() {
            row.set_subtitle("Start on a link");
        }
        row.add_suffix(&gtk::Label::builder().label(r3dbrowser_core::gestures::arrows(shape)).css_classes(["keycap"]).build());
        gestures.add_row(&row);
    }
    group.add(&gestures);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_site_is_named_however_it_is_typed() {
        for (typed, site) in [("lemonde.fr", "lemonde.fr"), (" https://www.Lemonde.fr/idees/?a=1 ", "www.lemonde.fr"), ("example.org:8080", "example.org")] {
            assert_eq!(host_of(typed).as_deref(), Some(site), "{typed}");
        }
        for typed in ["", "lemonde", "le monde.fr", ".fr", "https://", "a..b/"] {
            assert_eq!(host_of(typed), None, "{typed}");
        }
    }
}
