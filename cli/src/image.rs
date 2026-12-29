//! Programs from container images (change `add-images`): what an image holds
//! is a stranger's, and only [`layers`] turns it into paths.

mod layers;
mod tar;
#[cfg(test)]
mod tests;
