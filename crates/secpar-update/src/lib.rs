//! What every updater in Secpar shares: finding a release ([release]), downloading it so that a
//! broken connection picks up where it stopped ([fetch]), rebuilding it from a small patch
//! ([patch]) and putting a portable copy's new files in place with a way back ([swap]).
pub mod fetch;
pub mod patch;
pub mod release;
pub mod swap;
