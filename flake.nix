# ==================================================================================================
# agent-memory Development Flake
# ==================================================================================================

{
  description = "Local-first, harness-agnostic Rust memory and auto-dream engine for AI coding agents";

  nixConfig = {
    extra-substituters = [ "https://cache.hakula.xyz" ];
    extra-trusted-public-keys = [ "cache.hakula.xyz-1:QIKkBVb7KTMrX5owSjNM4cPF5qn7BmOqopdKbSfMHe0=" ];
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

          postInstall = ''
            mkdir -p "$out/share/agent-memory/skills"
            cp -r ./skills/. "$out/share/agent-memory/skills/"
          '';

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

        skills =
          pkgs.runCommand "agent-memory-skills-${version}"
            {
              meta = {
                description = "Bundled agent skills for agent-memory";
                homepage = agent-memory.meta.homepage;
                license = agent-memory.meta.license;
                platforms = pkgs.lib.platforms.all;
              };
            }
            ''
              mkdir -p "$out/share/agent-memory"
              cp -r ${pkgs.lib.cleanSource ./skills} "$out/share/agent-memory/skills"
            '';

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
          inherit agent-memory ox-plugin-memory skills;
          default = agent-memory;
        };

        # ------------------------------------------------------------------------------------------
        # Checks
        # ------------------------------------------------------------------------------------------
        checks = {
          package = self.packages.${system}.default;
          ox-plugin-memory = self.packages.${system}.ox-plugin-memory;
          skills = self.packages.${system}.skills;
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
        _final: prev:
        let
          packages = self.packages.${prev.stdenv.hostPlatform.system};
        in
        {
          inherit (packages) agent-memory ox-plugin-memory;
          agent-memory-skills = packages.skills;
        };
    };
}
