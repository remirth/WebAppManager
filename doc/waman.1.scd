waman(1)

# NAME

waman - Install and launch web apps (PWAs) on Linux

# SYNOPSIS

*waman* [OPTIONS] <COMMAND>

*waman install* [URL] [--name NAME] [--timeout SECONDS] [--dry-run] [--non-interactive]

*waman launch* [NAME]

*waman list*

*waman remove* [NAME]

# DESCRIPTION

*waman* (Waman) is a command-line tool for installing and launching Progressive Web Apps (PWAs) on Linux using Chromium-based browsers.

It automates the process of:
- Detecting web app manifests
- Creating desktop entries
- Managing app registry
- Launching installed apps

# OPTIONS

*-v*, *--verbose*
	Enable verbose output (overrides automatic dev-mode verbosity)

*--non-interactive*
	Run without prompting. Auto-accepts defaults and skips interactive confirmations.
	Install flow auto-generates app names from manifest/page content when --name is not provided.

*-V*, *--version*
	Print version information

*-h*, *--help*
	Print help information

# COMMANDS

*install* [URL]
	Install a web app from the given URL. If URL is not provided, you will be prompted to enter one.

	Options:
	*--name* <NAME>
		Specify the app name
	
	*--timeout* <SECONDS>
		Set installation timeout in seconds (default: 45)
	
	*--dry-run*
		Show what would be installed without making changes

*launch* [NAME]
	Launch an installed web app by name. If name is not provided, you will be prompted to select one.

*list*
	List all installed web apps.

*remove* [NAME]
	Remove an installed web app by name. If name is not provided, you will be prompted to select one.

*help*
	Print help information for a command.

# EXAMPLES

Install a web app:
	*waman install https://example.com*

Install with custom name:
	*waman install https://example.com --name "My App"*

Install with longer timeout:
	*waman install https://example.com --timeout 120*

Dry run (show what would be installed):
	*waman install https://example.com --dry-run*

Non-interactive install:
	*waman install https://example.com --name "My App" --non-interactive*

Launch an app:
	*waman launch "My App"*

List installed apps:
	*waman list*

Remove an app:
	*waman remove "My App"*

# ENVIRONMENT

*WAMAN_DEV*
	Set to "1", "true", or "yes" to enable development mode (enables verbose output)

*RUST_LOG*
	Set tracing log level (e.g., "debug", "trace")

# FILES

*$HOME/.config/Waman/registry.json*
	App registry file

*$HOME/.local/share/applications/waman-*.desktop*
	User desktop entries for installed apps

# SUPPORTED BROWSERS

- Google Chrome (stable, beta, unstable)
- Chromium
- Brave
- Vivaldi
- Microsoft Edge
- Opera
- Iridium
- Yandex Browser

# LIMITATIONS

Flatpak and Snap browser installations are not currently supported.

# SEE ALSO

Project repository: https://github.com/remirth/waman

# AUTHORS

Created by Remirth <n.jakob.bergstrom@outlook.com>
