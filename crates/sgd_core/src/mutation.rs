//! The write runner with transport and cancellation: the variant of `RunMutationAsync` in `GitRepository.cs` that takes
//! an authentication profile and a token. The plain `run_mutation` and the write lock are in `repository.rs` and
//! `state.rs`.

use crate::Git;
use crate::cancel::Cancel;
use crate::process::RunOptions;
use crate::transport::GitAuthentication;
use anyhow::Result;
use std::path::Path;

impl Git {
    /// Runs a write and requires success (C#: `RunMutationAsync`). With an authentication profile the command goes
    /// through the transport runner.
    pub(crate) fn run_mutation_with(&self, directory: &Path, args: &[String], mutation: &Mutation) -> Result<()> {
        let result = match mutation.authentication {
            Some(authentication) => self.run_transport(
                directory,
                args,
                mutation.cancel,
                Some(authentication),
                false,
                mutation.literal,
                mutation.input.clone(),
            )?,
            None => {
                let options = RunOptions {
                    write: true,
                    literal_paths: mutation.literal,
                    interactive: mutation.interactive,
                    input: mutation.input.clone(),
                    cancel: mutation.cancel.cloned(),
                    ..Default::default()
                };
                self.run_with(directory, args, &options)?
            }
        };
        result.ensure_success(&[])
    }

    /// `run_mutation` of arguments given as text, in a checkout, without options.
    pub(crate) fn run_plain_mutation(&self, directory: &Path, args: &[&str]) -> Result<()> {
        let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
        self.run_mutation_with(directory, &args, &Mutation::default())
    }
}

/// The optional parameters of `run_mutation`.
#[derive(Default)]
pub(crate) struct Mutation<'a> {
    pub literal: bool,
    pub interactive: bool,
    pub input: Option<Vec<u8>>,
    pub cancel: Option<&'a Cancel>,
    pub authentication: Option<&'a GitAuthentication>,
}
