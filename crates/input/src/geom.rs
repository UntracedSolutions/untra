#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub fn new(x: f64, y: f64) -> Self {
        Point { x, y }
    }
    pub fn dist(self, o: Point) -> f64 {
        {
            let (dx, dy) = (self.x - o.x, self.y - o.y);
            (dx * dx + dy * dy).sqrt()
        }
    }
}

/// Прямоугольник в координатах окна: видимая часть цели.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Rect { x, y, w, h }
    }
    pub fn center(&self) -> Point {
        Point::new(self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
    /// Целочисленные пиксели, чьи центры внутри (`[x, x+w)`).
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x < self.x + self.w && p.y >= self.y && p.y < self.y + self.h
    }
    /// Эффективная ширина цели для закона Фиттса: меньшая сторона.
    pub fn size(&self) -> f64 {
        self.w.min(self.h).max(1.0)
    }
}
