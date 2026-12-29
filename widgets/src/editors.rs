//! What is inside the windows that name and colour a tab group or a workspace. Each version puts
//! it into a window of the kind that shows there, and says what its buttons do.
use crate::icons;
use adw::prelude::*;
use gtk::{gdk, glib};
use gtk::glib::clone;
use r3dbrowser_core::groups::{COLORS, Group};
use r3dbrowser_core::workspaces::{self, Workspace};
use std::rc::Rc;

/// The colours to choose from, with `now` chosen.
fn swatches(now: usize, chosen: impl Fn(usize) + Clone + 'static) -> gtk::Box {
    let colors = gtk::Box::builder().spacing(6).halign(gtk::Align::Center).build();
    let mut first: Option<gtk::ToggleButton> = None;
    for (i, (label, _)) in COLORS.iter().enumerate() {
        let swatch = gtk::ToggleButton::builder()
            .tooltip_text(*label)
            .active(i == now % COLORS.len())
            .css_classes(["group-swatch".to_string(), format!("group-{i}")])
            .build();
        match &first {
            Some(first) => swatch.set_group(Some(first)),
            None => first = Some(swatch.clone()),
        }
        let chosen = chosen.clone();
        swatch.connect_toggled(move |swatch| {
            if swatch.is_active() {
                chosen(i);
            }
        });
        colors.append(&swatch);
    }
    colors
}

fn column() -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .margin_top(6)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build()
}

fn under_a_header(content: &gtk::Box) -> adw::ToolbarView {
    let toolbar = adw::ToolbarView::builder().content(content).build();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar
}

pub struct GroupEditor {
    pub root: adw::ToolbarView,
    pub name: adw::EntryRow,
    pub ungroup: gtk::Button,
    pub close: gtk::Button,
}

/// For naming, colouring and dissolving a group. `change` is called with what the user changed.
pub fn group(group: &Group, change: impl Fn(&dyn Fn(&mut Group)) + 'static) -> GroupEditor {
    let change = Rc::new(change);
    let name = adw::EntryRow::builder().title("Name").text(&group.name).build();
    let fields = adw::PreferencesGroup::new();
    fields.add(&name);
    let colors = swatches(group.color, clone!(
        #[strong]
        change,
        move |color| change(&|group| group.color = color)
    ));
    let ungroup = gtk::Button::builder().label("Ungroup").hexpand(true).build();
    let close = gtk::Button::builder().label("Close Group").hexpand(true).css_classes(["destructive-action"]).build();
    let buttons = gtk::Box::builder().spacing(8).homogeneous(true).build();
    buttons.append(&ungroup);
    buttons.append(&close);
    let content = column();
    content.append(&fields);
    content.append(&colors);
    content.append(&buttons);
    name.connect_changed(move |name| {
        let text = name.text().to_string();
        change(&|group| group.name = text.clone());
    });
    GroupEditor { root: under_a_header(&content), name, ungroup, close }
}

pub struct WorkspaceEditor {
    pub root: adw::ToolbarView,
    /// What is in it, from top to bottom, for a version that has more to put there.
    pub content: gtk::Box,
    pub name: adw::EntryRow,
    pub colors: gtk::Box,
    pub delete: gtk::Button,
}

/// For a workspace's name, picture and colour, and for deleting it, which the last one does not
/// offer. `change` is called with what the user changed.
pub fn workspace(workspace: &Workspace, last: bool, change: impl Fn(&dyn Fn(&mut Workspace)) + 'static) -> WorkspaceEditor {
    let change = Rc::new(change);
    let name = adw::EntryRow::builder().title("Name").text(&workspace.name).max_length(24).build();
    let emoji = adw::EntryRow::builder().title("Or an emoji as its picture").max_length(8).build();
    if workspace.shape().is_none() {
        emoji.set_text(&workspace.icon);
    }
    let fields = adw::PreferencesGroup::new();
    fields.add(&name);

    // The shapes, in a colour that both palettes show.
    let grey = gdk::RGBA::new(0.55, 0.55, 0.6, 1.0);
    let shapes = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .max_children_per_line(6)
        .min_children_per_line(6)
        .halign(gtk::Align::Center)
        .row_spacing(4)
        .column_spacing(4)
        .build();
    let mut buttons: Vec<gtk::ToggleButton> = vec![];
    for (shape, label, path) in workspaces::icons() {
        let picture = gtk::Image::builder().paintable(&icons::shape(path, &grey)).pixel_size(18).build();
        let button = gtk::ToggleButton::builder()
            .child(&picture)
            .tooltip_text(label)
            .active(workspace.icon == shape)
            .css_classes(["flat", "workspace-shape"])
            .build();
        if let Some(first) = buttons.first() {
            button.set_group(Some(first));
        }
        button.connect_toggled(clone!(
            #[strong]
            change,
            #[weak]
            emoji,
            move |button| {
                if button.is_active() {
                    emoji.set_text("");
                    change(&|w| w.icon = shape.into());
                }
            }
        ));
        shapes.insert(&button, -1);
        buttons.push(button);
    }
    emoji.connect_changed(clone!(
        #[strong]
        change,
        move |emoji| {
            let text = emoji.text().trim().to_string();
            if !text.is_empty() {
                buttons.iter().for_each(|b| b.set_active(false));
                change(&|w| w.icon = text.clone());
            }
        }
    ));
    let pictures = adw::PreferencesGroup::new();
    pictures.add(&emoji);
    let colors = swatches(workspace.color, clone!(
        #[strong]
        change,
        move |color| change(&|w| w.color = color)
    ));
    let delete = gtk::Button::builder().label("Delete Workspace…").css_classes(["destructive-action"]).visible(!last).build();
    let content = column();
    for part in [fields.upcast_ref::<gtk::Widget>(), shapes.upcast_ref(), pictures.upcast_ref(), colors.upcast_ref(), delete.upcast_ref()] {
        content.append(part);
    }
    name.connect_changed(move |name| {
        let text = name.text().to_string();
        change(&|w| w.name = text.clone());
    });
    WorkspaceEditor { root: under_a_header(&content), content, name, colors, delete }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// All widgets of a kind under `root`.
    fn all<W: IsA<gtk::Widget>>(root: &gtk::Widget, found: &mut Vec<W>) {
        if let Some(widget) = root.downcast_ref::<W>() {
            found.push(widget.clone());
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            all(&widget, found);
            child = widget.next_sibling();
        }
    }

    /// Needs a display. usage: scripts/headless.sh 60 <test program> --include-ignored --exact editors::tests::what_is_changed_is_told
    #[test]
    #[ignore]
    fn what_is_changed_is_told() {
        adw::init().unwrap();
        let group = Rc::new(RefCell::new(Group { id: 3, name: "Work".into(), color: 2, collapsed: false }));
        let editor = self::group(&group.borrow(), clone!(
            #[strong]
            group,
            move |edit| edit(&mut group.borrow_mut())
        ));
        let mut swatches = vec![];
        all::<gtk::ToggleButton>(editor.root.upcast_ref(), &mut swatches);
        assert_eq!((swatches.len(), swatches.iter().position(|swatch| swatch.is_active())), (COLORS.len(), Some(2)));
        swatches[5].set_active(true);
        editor.name.set_text("Play");
        assert_eq!((group.borrow().name.as_str(), group.borrow().color, group.borrow().id), ("Play", 5, 3));
        assert_eq!((editor.ungroup.label().unwrap().as_str(), editor.close.label().unwrap().as_str()), ("Ungroup", "Close Group"));

        let space = Rc::new(RefCell::new(Workspace { id: 2, name: "Games".into(), icon: "gamepad".into(), color: 1, container: Some(4) }));
        let editor = workspace(&space.borrow(), false, clone!(
            #[strong]
            space,
            move |edit| edit(&mut space.borrow_mut())
        ));
        let mut buttons = vec![];
        all::<gtk::ToggleButton>(editor.root.upcast_ref(), &mut buttons);
        let shapes = workspaces::icons();
        assert_eq!(buttons.len(), shapes.len() + COLORS.len());
        let chosen = buttons.iter().position(|button| button.is_active()).unwrap();
        assert_eq!(shapes[chosen].0, "gamepad");
        buttons[0].set_active(true);
        assert_eq!(space.borrow().icon, shapes[0].0);
        buttons[shapes.len() + 3].set_active(true);
        let mut rows = vec![];
        all::<adw::EntryRow>(editor.root.upcast_ref(), &mut rows);
        rows[1].set_text("🧪");
        assert!(buttons[..shapes.len()].iter().all(|button| !button.is_active()), "an emoji is in place of a shape");
        editor.name.set_text("Lab");
        assert_eq!(*space.borrow(), Workspace { id: 2, name: "Lab".into(), icon: "🧪".into(), color: 3, container: Some(4) });
        assert!(editor.delete.is_visible() && editor.colors.parent().as_ref() == Some(editor.content.upcast_ref()));
        assert!(!workspace(&space.borrow(), true, |_| {}).delete.is_visible(), "the last workspace stays");
    }
}
