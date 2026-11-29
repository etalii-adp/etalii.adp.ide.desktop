//! Where an element is drawn: the conversion between a session's positions and the canvas's units. It is in
//! `adp-drawing`, so that a host without a window places what this canvas places (etalii.adp spec 095).

pub use adp_drawing::placement::*;
