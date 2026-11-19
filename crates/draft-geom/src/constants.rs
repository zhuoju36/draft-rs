//! 容差常量。

use std::f64::consts::PI;


/// 参数（0..1、角度、多段线参数 u）判定容差。
pub const PARAM_EPS: f64 = 1e-9;
/// 点重合容差（世界坐标）。与 bio 侧 `POINT_EPS` 一致。
pub const POINT_EPS: f64 = 1e-6;
/// 整圆。
pub const TWO_PI: f64 = 2.0 * PI;
