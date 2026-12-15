{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.services.presentation-reminder;
in

{
  options.services.presentation-reminder = {
    enable = lib.mkEnableOption "presentation-reminder, a small Discord bot that tracks a recurring class presentation queue in SQLite";

    discordToken = lib.mkOption {
      description = "path to file containing Discord bot token, required";
      type = lib.types.str;
    };

    adminUserIds = lib.mkOption {
      description = "path to file containing comma-separated Discord admin user IDs";
      type = lib.types.nullOr lib.types.str;
      default = null;
    };

    databasePath = lib.mkOption {
      description = "path to presentation database";
      type = lib.types.str;
      default = "./data/presentations.db";
    };

    guildID = lib.mkOption {
      description = "register slash commands to this guild instantly during development";
      type = lib.types.nullOr lib.types.int;
      example = 123456789012345678;
    };

    adminRoleID = lib.mkOption {
      description = "restrict management commands to members with this role";
      type = lib.types.nullOr lib.types.int;
      example = 123456789012345678;
    };

    defaultLogChannelID = lib.mkOption {
      description = "fallback audit log channel";
      type = lib.types.nullOr lib.types.int;
      example = 123456789012345678;
    };

    package = lib.mkPackageOption (pkgs // {
      presentation-reminder = pkgs.callPackage ./default.nix {};
    }) "presentation-reminder" {};
  };

  config = lib.mkIf cfg.enable {
    systemd.services.presentation-reminder = {
      description = "A small Discord bot that tracks a recurring class presentation queue in SQLite.";
      after = [ "network.target" ];
      reloadIfChanged = true;

      script = ''
        export DISCORD_TOKEN=$(cat ${cfg.discordToken})
        ${lib.optionalString (cfg.adminUserIds != null) ''
          export ADMIN_USER_IDS=$(cat ${cfg.adminUserIds})
        ''}
        exec ${cfg.package}/bin/presentation-reminder
      '';

      serviceConfig = {
        User = "presentation-reminder";
        Group = "presentation-reminder";

        Type = "simple";
        Restart = "always";
        KillMode = "mixed";

        StateDirectory = "presentation-reminder";
        StateDirectoryMode = "0700";

        WorkingDirectory = "/var/lib/presentation-reminder";

        # Sandboxing related configuration
        DynamicUser = true;
        ProtectHome = true;
        ProtectProc = "invisible";
        ProtectClock = true;
        ProtectHostname = true;
        ProtectControlGroups = true;
        ProtectKernelLogs = true;
        ProtectKernelModules = true;
        ProtectKernelTunables = true;
        PrivateUsers = true;
        PrivateDevices = true;
        RestrictRealtime = true;
        RestrictAddressFamilies = [
          "AF_INET"
          "AF_INET6"
          "AF_UNIX"
        ];
        LockPersonality = true;
        DevicePolicy = "closed";
      };

      environment = {
        DATABASE_PATH		= cfg.databasePath;
        GUILD_ID		= cfg.guildID;
        ADMIN_ROLE_ID		= cfg.adminRoleID;
        DEFAULT_LOG_CHANNEL_ID	= cfg.defaultLogChannelID;
      };
    };
  };
}
