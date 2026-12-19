//! HyperTask's own small charts. The always-visible sidebar uses these instead of gpui-kit's `AreaChart`, which carries
//! axes and hit-testing machinery five mini charts don't need.

pub mod flow;
pub mod monotone;
pub mod sparkline;
pub mod stacked;
