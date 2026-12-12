# ==================================================================================================
# agent-memory Development Flake
# ==================================================================================================

{
  description = "Local-first, harness-agnostic Rust memory and auto-dream engine for AI coding agents";

  nixConfig = {
    extra-substituters = [ "https://hakula.cachix.org" ];
    extra-trusted-public-keys = [ "hakula.cachix.org-1:7zwB3fhMfReHdOjh6DmnaLXgqbPDBcojvN9F+osZw0k=" ];
  };

  # ------------------------------------------------------------------------------------------------
  # Inputs
  # ------------------------------------------------------------------------------------------------
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.11";

    devkit = {
      url = "github:hakulab/devkit/v7";
      inputs.nixpkgs.follows = "nixpkgs";
    };

    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  # ------------------------------------------------------------------------------------------------
  # Outputs
  # ------------------------------------------------------------------------------------------------
  outputs =
    {
      self,
      nixpkgs,
      devkit,
      rust-overlay,
    }:
    let
      cargoToml = builtins.fromTOML (builtins.readFile ./Cargo.toml);
      inherit (cargoToml.workspace.package) version;
    in
    (devkit.lib.eachSystem devkit.lib.systems (
      system:
      let
        pkgs = nixpkgs.legacyPackages.${system};

        rustBin = rust-overlay.lib.mkRustBin { } pkgs;
        rustToolchain = rustBin.fromRustupToolchainFile ./rust-toolchain.toml;
        rustPlatform = pkgs.makeRustPlatform {
          cargo = rustToolchain;
          rustc = rustToolchain;
        };

        agent-memory = rustPlatform.buildRustPackage {
          pname = "agent-memory";
          inherit version;
          src = pkgs.lib.cleanSource ./.;
          cargoLock.lockFile = ./Cargo.lock;

          # Required because nixpkgs's cargoSetupHook sets LIBSQLITE3_SYS_USE_PKG_CONFIG=1.
          nativeBuildInputs = [ pkgs.pkg-config ];
          buildInputs = [ pkgs.sqlite ];
          nativeCheckInputs = [ pkgs.git ];

          meta = {
            description = "Local-first, harness-agnostic Rust memory and auto-dream engine for AI coding agents";
            homepage = "https://github.com/hakulab/agent-memory";
            license = pkgs.lib.licenses.mit;
            mainProgram = "agent-memory";
            platforms = pkgs.lib.platforms.unix;
          };
        };

        ox-plugin-memory = pkgs.writeShellApplication {
          name = "ox-plugin-memory";
          text = ''
            exec ${pkgs.lib.getExe agent-memory} serve --ox-plugin "$@"
          '';

          meta = {
            description = "ox-protocol v1 memory plugin wrapper for agent-memory";
            homepage = agent-memory.meta.homepage;
            license = agent-memory.meta.license;
            mainProgram = "ox-plugin-memory";
            platforms = agent-memory.meta.platforms;
          };
        };

        # ------------------------------------------------------------------------------------------
        # Pre-commit Hooks
        # ------------------------------------------------------------------------------------------
        dk = devkit.lib.mkLib pkgs;
        preCommit = dk.preCommit {
          src = ./.;
          hooks = {
            # Rust
            clippy = {
              enable = true;
              packageOverrides = {
                cargo = rustToolchain;
                clippy = rustToolchain;
              };
              settings.extraArgs = "--all-targets";
            };
            rustfmt = {
              enable = true;
              packageOverrides = {
                cargo = rustToolchain;
                rustfmt = rustToolchain;
              };
            };

            # Config
            prettier.enable = true;
            taplo.enable = true;

            # Shell
            shellcheck.enable = true;
            shfmt.enable = true;
          };
        };
      in
      {
        # ------------------------------------------------------------------------------------------
        # Packages
        # ------------------------------------------------------------------------------------------
        packages = {
          inherit agent-memory ox-plugin-memory;
          default = agent-memory;
        };

        # ------------------------------------------------------------------------------------------
        # Checks
        # ------------------------------------------------------------------------------------------
        checks = {
          package = self.packages.${system}.default;
          ox-plugin-memory = self.packages.${system}.ox-plugin-memory;
        };

        # ------------------------------------------------------------------------------------------
        # Dev Shells
        # ------------------------------------------------------------------------------------------
        devShells.default = pkgs.mkShell {
          name = "agent-memory-dev";

          packages = [
            rustToolchain
            pkgs.cargo-deny
            pkgs.cargo-llvm-cov
          ];

          inputsFrom = [ preCommit ];

          env.RUST_BACKTRACE = "1";
        };

        # ------------------------------------------------------------------------------------------
        # Formatter
        # ------------------------------------------------------------------------------------------
        formatter = pkgs.nixfmt-tree;
      }
    ))
    // {
      # --------------------------------------------------------------------------------------------
      # Overlays
      # --------------------------------------------------------------------------------------------
      overlays.default =
        _final: prev: builtins.removeAttrs self.packages.${prev.stdenv.hostPlatform.system} [ "default" ];
    };
}
