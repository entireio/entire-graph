// Valid Rust constructs that the pinned grammar must keep.
// pin: enum Event
// pin: field Circle.r
// pin: function fetch
// pin: function helper
// pin: method Circle.area
// pin: method Circle.fmt
// pin: method Shape.area
// pin: struct Circle
// pin: trait Shape
use std::fmt;

pub trait Shape {
    fn area(&self) -> f64;
}

#[derive(Debug, Clone)]
pub struct Circle {
    pub r: f64,
}

impl Shape for Circle {
    fn area(&self) -> f64 {
        3.14 * self.r * self.r
    }
}

impl fmt::Display for Circle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.r)
    }
}

pub enum Event {
    Click { x: i32, y: i32 },
    Key(char),
}

pub async fn fetch<T: Default>() -> T {
    T::default()
}

pub const LIMIT: usize = 3;

pub type Result2<T> = Result<T, String>;

macro_rules! square {
    ($x:expr) => {
        $x * $x
    };
}

pub mod inner {
    pub fn helper() -> i32 {
        let Some(v) = Some(1) else { return 0 };
        v
    }
}
