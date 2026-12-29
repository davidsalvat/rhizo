//! Programs from container images (change `add-images`): what an image holds
//! is a stranger's, and only [`layers`] turns it into paths.

mod ask;
#[cfg(test)]
mod ask_tests;
mod layers;
pub mod run;
mod saved;
#[cfg(test)]
mod saved_tests;
mod start;
#[cfg(test)]
mod start_tests;
mod tar;
#[cfg(test)]
mod tests;
