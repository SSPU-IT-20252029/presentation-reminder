{
  description = "A small Discord bot that tracks a recurring class presentation queue in SQLite.";

  inputs = {
    nixpkgs.url = "https://channels.nixos.org/nixpkgs-unstable/nixexprs.tar.zst";
  };

  outputs = inputs: {
    packages = builtins.mapAttrs (system: pkgs: {
      presentation-reminder = pkgs.callPackage ./default.nix {};

      default = inputs.self.packages.${system}.presentation-reminder;
    }) inputs.nixpkgs.legacyPackages;

    nixosModules = {
      presentation-reminder = import ./module.nix;

      default = inputs.self.nixosModules.presentation-reminder;
    };
  };
}
