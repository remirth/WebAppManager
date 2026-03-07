wao(1)

# NAME

wao - Install and launch web apps (PWAs) on Linux

# SYNOPSIS

*wao* [OPTIONS] <COMMAND>

*wao install* [URL] [--name NAME] [--timeout SECONDS] [--dry-run]

*wao launch* [NAME]

*wao list*

*wao remove* [NAME]

# DESCRIPTION

*wao* (WebAppOpener) is a command-line tool for installing and launching Progressive Web Apps (PWAs) on Linux using Chromium-based browsers.

It automates the process of:
- Detecting web app manifests
- Creating desktop entries
- Managing app registry
- Launching installed apps

# OPTIONS

*-v*, *--verbose*
	Enable verbose output (overrides automatic dev-mode verbosity)

*--trace-fetch*
	Trace HTTP fetches (dump response body on errors)

*--non-interactive*
	Non-interactive mode (fail if user input required)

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
		Set installation timeout (default: 45)
	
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
	*wao install https://example.com*

Install with custom name:
	*wao install https://example.com --name "My App"*

Dry run (show what would be installed):
	*wao install https://example.com --dry-run*

Non-interactive install:
	*wao install https://example.com --name "My App" --non-interactive*

Launch an app:
	*wao launch "My App"*

List installed apps:
	*wao list*

Remove an app:
	*wao remove "My App"*

# ENVIRONMENT

*WAO_VERBOSE*
	Set to "1", "true", or "yes" to enable verbose output

*WAO_DEV*
	Set to "1", "true", or "yes" to enable development mode

*RUST_LOG*
	Set tracing log level (e.g., "debug", "trace")

# FILES

*$HOME/.config/WebAppOpener/registry.json*
	App registry file

*$HOME/.local/share/applications/*
	User desktop entries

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

*webappopener*(1) - Alias for *wao*(1)

Project repository: https://github.com/remirth/WebAppOpener

# AUTHORS

Created by Remirth <n.jakob.bergstrom@outlook.com>
