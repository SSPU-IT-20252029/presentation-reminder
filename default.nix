{
  lib,
  rustPlatform,
  sqlite
}:

rustPlatform.buildRustPackage {
  pname = "presentation-reminder";
  version = "0.1.0";

  src = ./.;

  cargoHash = "sha256-1yBhTtDYGNa6rkfYRHNzND6Cve0QSeMm1ib/XsBwCzI=";

  buildInputs = [ sqlite ];

  meta = {
    description = "A small Discord bot that tracks a recurring class presentation queue in SQLite.";
    homepage = "https://github.com/SSPU-IT-20252029/presentation-reminder";
    license = lib.licenses.mit;
    maintainers = [];
  };
}
