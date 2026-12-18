//! Mouse gestures: which shape was drawn with the right button held, and what each shape does.
//! No GTK widgets here; `browser/gestures.rs` follows the mouse.

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}
use Direction::{Down, Left, Right, Up};

/// How far the pointer goes one way, in pixels, before that is a stroke. Less is a shaky click.
pub const STROKE: f64 = 30.0;
/// A turn counts when the new way leads by this much. A line that merely slants is the stroke
/// before it, drawn carelessly.
const CLEAR_TURN: f64 = 1.5;
/// No gesture has more strokes than this; a longer scribble is none.
const MOST_STROKES: usize = 4;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Gesture {
    Back,
    Forward,
    NewTab,
    /// Only when the gesture began on a link.
    OpenLink,
    CloseTab,
    Reload,
    ReopenTab,
}

/// Every gesture, as Vivaldi and Opera have them.
pub const GESTURES: &[(&[Direction], Gesture)] = &[
    (&[Left], Gesture::Back),
    (&[Right], Gesture::Forward),
    (&[Up], Gesture::NewTab),
    (&[Down], Gesture::OpenLink),
    (&[Down, Right], Gesture::CloseTab),
    (&[Up, Down], Gesture::Reload),
    (&[Down, Left], Gesture::ReopenTab),
];

impl Gesture {
    pub fn label(self) -> &'static str {
        match self {
            Gesture::Back => "Back",
            Gesture::Forward => "Forward",
            Gesture::NewTab => "New Tab",
            Gesture::OpenLink => "Open Link in New Tab",
            Gesture::CloseTab => "Close Tab",
            Gesture::Reload => "Reload",
            Gesture::ReopenTab => "Reopen Closed Tab",
        }
    }

    /// The command in `ACTIONS` that the gesture runs. Opening a link is no command: it needs the link.
    pub fn action(self) -> Option<&'static str> {
        match self {
            Gesture::Back => Some("back"),
            Gesture::Forward => Some("forward"),
            Gesture::NewTab => Some("new-tab"),
            Gesture::OpenLink => None,
            Gesture::CloseTab => Some("close-tab"),
            Gesture::Reload => Some("reload"),
            Gesture::ReopenTab => Some("reopen-tab"),
        }
    }
}

/// The strokes in the path of the pointer, given as the points it passed. Empty if it never went
/// `STROKE` pixels one way, as in a click with an unsteady hand.
pub fn strokes(points: &[(f64, f64)]) -> Vec<Direction> {
    let mut strokes = Vec::new();
    let Some(mut from) = points.first().copied() else { return strokes };
    for &(x, y) in points {
        let (dx, dy) = (x - from.0, y - from.1);
        if dx.hypot(dy) < STROKE {
            continue;
        }
        from = (x, y);
        let sideways = dx.abs() >= dy.abs();
        let way = match (sideways, dx < 0.0, dy < 0.0) {
            (true, true, _) => Left,
            (true, false, _) => Right,
            (false, _, true) => Up,
            (false, _, false) => Down,
        };
        let (along, across) = if sideways { (dx.abs(), dy.abs()) } else { (dy.abs(), dx.abs()) };
        let turn = strokes.last().is_some_and(|last| *last != way);
        if strokes.is_empty() || (turn && along >= across * CLEAR_TURN) {
            strokes.push(way);
        }
    }
    strokes
}

/// What a shape does, if anything.
pub fn gesture(strokes: &[Direction]) -> Option<Gesture> {
    if strokes.len() > MOST_STROKES {
        return None;
    }
    GESTURES.iter().find(|(shape, _)| *shape == strokes).map(|(_, gesture)| *gesture)
}

/// A shape as arrows, to show while it is drawn and in the settings.
pub fn arrows(strokes: &[Direction]) -> String {
    let arrow = |way: &Direction| match way {
        Left => '←',
        Right => '→',
        Up => '↑',
        Down => '↓',
    };
    strokes.iter().map(arrow).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A path through these corners, with a point every few pixels and a hand that shakes.
    fn path(corners: &[(f64, f64)]) -> Vec<(f64, f64)> {
        let mut points = vec![corners[0]];
        for pair in corners.windows(2) {
            let ((x0, y0), (x1, y1)) = (pair[0], pair[1]);
            let steps = ((x1 - x0).hypot(y1 - y0) / 7.0).ceil() as usize;
            for step in 1..=steps {
                let part = step as f64 / steps as f64;
                let shake = if step % 2 == 0 { 2.0 } else { -2.0 };
                points.push((x0 + (x1 - x0) * part + shake, y0 + (y1 - y0) * part - shake));
            }
        }
        points
    }

    fn drawn(corners: &[(f64, f64)]) -> Option<Gesture> {
        gesture(&strokes(&path(corners)))
    }

    #[test]
    fn straight_lines_are_single_strokes() {
        assert_eq!(strokes(&path(&[(300.0, 300.0), (180.0, 300.0)])), [Left]);
        assert_eq!(strokes(&path(&[(300.0, 300.0), (420.0, 310.0)])), [Right]);
        assert_eq!(strokes(&path(&[(300.0, 300.0), (290.0, 150.0)])), [Up]);
        assert_eq!(strokes(&path(&[(300.0, 300.0), (300.0, 480.0)])), [Down]);
        // A long line is still one stroke, also when it slants a good deal.
        assert_eq!(strokes(&path(&[(900.0, 300.0), (100.0, 520.0)])), [Left]);
        assert_eq!(strokes(&path(&[(300.0, 100.0), (420.0, 700.0)])), [Down]);
    }

    #[test]
    fn a_click_with_a_shaky_hand_is_no_gesture() {
        assert!(strokes(&[]).is_empty());
        assert!(strokes(&[(10.0, 10.0)]).is_empty());
        assert!(strokes(&path(&[(300.0, 300.0), (318.0, 312.0), (296.0, 305.0)])).is_empty());
        // Just short of a stroke, and just past it.
        assert!(strokes(&[(0.0, 0.0), (STROKE - 1.0, 0.0)]).is_empty());
        assert_eq!(strokes(&[(0.0, 0.0), (STROKE, 0.0)]), [Right]);
    }

    #[test]
    fn turns_are_found_with_round_corners_and_slanted_lines() {
        assert_eq!(strokes(&path(&[(300.0, 300.0), (300.0, 420.0), (430.0, 420.0)])), [Down, Right]);
        assert_eq!(strokes(&path(&[(300.0, 300.0), (300.0, 420.0), (170.0, 420.0)])), [Down, Left]);
        assert_eq!(strokes(&path(&[(300.0, 300.0), (300.0, 180.0), (300.0, 320.0)])), [Up, Down]);
        // A corner cut round, and lines that lean.
        assert_eq!(strokes(&path(&[(300.0, 300.0), (310.0, 400.0), (340.0, 430.0), (460.0, 445.0)])), [Down, Right]);
        assert_eq!(strokes(&path(&[(300.0, 300.0), (320.0, 170.0), (335.0, 330.0)])), [Up, Down]);
        // A hook at the end shorter than a stroke is the hand leaving the mouse.
        assert_eq!(strokes(&path(&[(300.0, 300.0), (160.0, 300.0), (160.0, 318.0)])), [Left]);
        // A line that wavers around a slant is one stroke, not a staircase.
        assert_eq!(strokes(&path(&[(100.0, 100.0), (200.0, 180.0), (300.0, 280.0), (400.0, 360.0)])), [Right]);
    }

    #[test]
    fn shapes_do_what_vivaldi_and_opera_do() {
        assert_eq!(drawn(&[(300.0, 300.0), (150.0, 300.0)]), Some(Gesture::Back));
        assert_eq!(drawn(&[(300.0, 300.0), (450.0, 300.0)]), Some(Gesture::Forward));
        assert_eq!(drawn(&[(300.0, 300.0), (300.0, 150.0)]), Some(Gesture::NewTab));
        assert_eq!(drawn(&[(300.0, 300.0), (300.0, 450.0)]), Some(Gesture::OpenLink));
        assert_eq!(drawn(&[(300.0, 300.0), (300.0, 450.0), (450.0, 450.0)]), Some(Gesture::CloseTab));
        assert_eq!(drawn(&[(300.0, 300.0), (300.0, 150.0), (300.0, 300.0)]), Some(Gesture::Reload));
        assert_eq!(drawn(&[(300.0, 300.0), (300.0, 450.0), (150.0, 450.0)]), Some(Gesture::ReopenTab));
        // Shapes that mean nothing do nothing.
        assert_eq!(drawn(&[(300.0, 300.0), (150.0, 300.0), (150.0, 150.0)]), None);
        assert_eq!(drawn(&[(300.0, 300.0), (300.0, 300.0)]), None);
        let scribble = [Left, Right, Left, Right, Left];
        assert_eq!(gesture(&scribble), None);
    }

    #[test]
    fn every_gesture_runs_a_command_that_exists() {
        for (shape, gesture) in GESTURES {
            assert!(!shape.is_empty() && !gesture.label().is_empty());
            if let Some(name) = gesture.action() {
                let action = crate::actions::ACTIONS.iter().find(|a| a.name == name);
                assert_eq!(action.map(|a| a.label), Some(gesture.label()), "{name}");
            }
            assert_eq!(GESTURES.iter().filter(|(other, _)| other == shape).count(), 1, "{shape:?} is listed twice");
        }
        assert_eq!(arrows(&[Down, Right]), "↓→");
        assert_eq!(arrows(&[Up, Left]), "↑←");
    }
}
