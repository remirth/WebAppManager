# WebAppOpener Roadmap

This document outlines planned features and improvements for WebAppOpener.

## Short Term

### Firefox Support
Extend browser detection and policy management to support Firefox in addition to Chromium-based browsers. This would include:
- Firefox profile detection
- Firefox PWA installation methods
- Cross-browser app registry

### Testing Infrastructure
- Integration tests for install/remove flows
- Test fixtures for various website types
- CI/CD pipeline for automated testing

## Medium Term

### Cross-Platform Support
Expand beyond Linux to support:
- **Windows** - Registry-based installation, Start Menu shortcuts
- **macOS** - App bundle creation, Dock integration

This requires abstracting platform-specific operations behind the infrastructure layer.

### Flatpak/Snap Browser Support
Add support for browsers installed via:
- **Flatpak** - Handle sandboxed execution and different desktop file locations
- **Snap** - Similar sandbox considerations

These require special handling due to their containerized nature and different filesystem layouts.

## Long Term

### GUI Mode
Optional graphical interface for users who prefer not to use the command line:
- GTK or Qt-based interface
- Visual app management
- Icon preview and selection
- Drag-and-drop URL installation

### Advanced Features
- **App categorization** - Organize apps by category
- **Import/Export** - Backup and restore app configurations
- **App updates** - Detect and update outdated PWAs
- **Custom CSS/JS injection** - Per-app styling and scripting

## Completed

- ✅ Core install/launch/list/remove functionality
- ✅ Clean Architecture structure
- ✅ Quality gate enforcement
- ✅ Concurrent file processing for better performance
- ✅ Manual PWA installation for auth-required sites
- ✅ --version, --dry-run, --non-interactive flags
- ✅ Registry caching with DashMap
- ✅ System limits detection

## Contributing

Want to work on one of these features? Check the issues or open a new one to discuss implementation approaches.
