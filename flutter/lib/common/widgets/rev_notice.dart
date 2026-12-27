import 'package:flutter/material.dart';

/// Only an explicit choice can enable diagnostics.
class RevNotice extends StatefulWidget {
  const RevNotice({
    super.key,
    required this.label,
    required this.save,
  });

  final String Function(String) label;
  final Future<void> Function(bool) save;

  @override
  State<RevNotice> createState() => _RevNoticeState();
}

class _RevNoticeState extends State<RevNotice> {
  bool _saving = false;
  bool _failed = false;

  Future<void> _save(bool value) async {
    if (_saving) return;
    setState(() {
      _saving = true;
      _failed = false;
    });
    try {
      await widget.save(value);
      if (mounted) Navigator.of(context).pop();
    } catch (_) {
      if (mounted) {
        setState(() {
          _saving = false;
          _failed = true;
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = widget.label;
    final theme = Theme.of(context);
    final body = theme.textTheme.bodyMedium?.copyWith(height: 1.5);

    return AlertDialog(
      scrollable: true,
      insetPadding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
      titlePadding: const EdgeInsets.fromLTRB(24, 22, 24, 0),
      contentPadding: const EdgeInsets.fromLTRB(24, 10, 24, 18),
      actionsPadding: const EdgeInsets.fromLTRB(16, 0, 20, 16),
      title: Row(children: [
        Flexible(
          child: Text(t('Diagnostics and improvement'),
              style: theme.textTheme.titleLarge
                  ?.copyWith(fontSize: 20, fontWeight: FontWeight.w600)),
        ),
        Tooltip(
          message: t('rev-diagnostics-prompt-tip'),
          triggerMode: TooltipTriggerMode.tap,
          waitDuration: const Duration(milliseconds: 250),
          showDuration: const Duration(seconds: 10),
          margin: const EdgeInsets.symmetric(horizontal: 16),
          child: Padding(
            padding: const EdgeInsets.all(8),
            child: Icon(Icons.help_outline, size: 18, color: theme.hintColor),
          ),
        ),
      ]),
      content: SizedBox(
        width: 392,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          mainAxisSize: MainAxisSize.min,
          children: [
            Text(t('rev-diagnostics-intro'), style: body),
            const SizedBox(height: 10),
            Text(t('rev-diagnostics-privacy'),
                style: theme.textTheme.bodySmall?.copyWith(
                    height: 1.5, color: theme.colorScheme.onSurfaceVariant)),
            if (_failed) ...[
              const SizedBox(height: 10),
              Semantics(
                liveRegion: true,
                child: Text(t('rev-diagnostics-error'),
                    style: body?.copyWith(color: theme.colorScheme.error)),
              ),
            ],
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: _saving ? null : () => _save(false),
          child: Text(t("Don't upload")),
        ),
        ElevatedButton(
          onPressed: _saving ? null : () => _save(true),
          style: ElevatedButton.styleFrom(
              minimumSize: const Size(100, 40), elevation: 0),
          child: Text(t('Allow uploads')),
        ),
      ],
    );
  }
}
