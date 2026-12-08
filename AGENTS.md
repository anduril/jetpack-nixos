# AGENTS.md

This repository is jetpack-nixos. It provides NixOS support for NVIDIA Jetson devkits.

## Writing style

Use ASD-STE100 Simplified Technical English (STE) for all text you write. This includes commit messages, PR descriptions, comments, and docs.

- Write short sentences. Use one idea in each sentence.
- Use the active voice. Use the imperative for instructions.
- Use simple, common words. Do not use idioms or slang.
- Use the same word for the same thing every time.
- Do not use a noun as a verb, or the reverse, if you can avoid it.

## Scope

This repository contains hardware support for devkits only. Hardware support for other carrier boards is out of scope.

Generic bug fixes and improvements are also allowed. They must not be specific to a carrier board, or they must also affect devkits.

Before you add a patch, show that the bug can occur on a devkit with a base NixOS devkit closure. If you cannot, do not add the patch here.

## Commits

Commits are merged directly into master. Keep the commit history clean, like a patch series. Each commit is one logical change. Squash fixup and work-in-progress commits before you merge.

## Testing

Run `nix flake check` before you push. It also checks the formatting.

Build the derivations that your change affects. For a configuration, build `.#nixosConfigurations.<affectedConfiguration>.config.system.build.toplevel` or a representative attribute.

## Coding style

- Keep each change in scope. Do not add refactors, cleanup, or unrelated fixes to a change. Do not improve adjacent code, comments, or formatting. Report unrelated problems as a separate issue.
- Add a comment only to explain why. Do not describe what the code does. Use a phrase or one or two sentences. If a file has no comments, add none unless there is a real hidden trap.
- Write the simplest code that is obviously correct. Do not add speculative abstractions, options, or configuration that nobody asked for. Do not add error handling for states that cannot occur.
