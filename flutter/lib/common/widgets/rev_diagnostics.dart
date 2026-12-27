import 'package:flutter/material.dart';
import 'package:flutter_hbb/common.dart';
import 'package:flutter_hbb/consts.dart';
import 'package:flutter_hbb/models/platform_model.dart';
import 'rev_notice.dart';

bool _noticeShowing = false;
bool _writingChoice = false;

Future<void> _store(bool allowed) async {
  if (_writingChoice) throw StateError('Choice pending');
  _writingChoice = true;
  try {
    await bind.mainSetOption(
        key: kOptionRevDiagnostics, value: allowed ? 'Y' : 'N');
  } finally {
    _writingChoice = false;
  }
}

// Only the visible main application may prompt. No upload is permitted
// until this device has saved a choice. A dismissal is not consent.
void scheduleRevNotice(BuildContext context) {
  if (isWeb) return;
  WidgetsBinding.instance.addPostFrameCallback((_) async {
    if (!context.mounted ||
        _noticeShowing ||
        bind.mainGetOptionSync(key: kOptionRevDiagnostics) == 'N' ||
        bind.mainGetOptionSync(key: kOptionRevNotice).startsWith('1-')) {
      return;
    }
    _noticeShowing = true;
    try {
      await showDialog<void>(
        context: context,
        barrierDismissible: false,
        builder: (_) => RevNotice(label: (s) => translate(s), save: _store),
      );
    } finally {
      _noticeShowing = false;
    }
  });
}

Future<void> setRevDiagnostics(BuildContext context, bool allowed) async {
  try {
    await _store(allowed);
  } catch (_) {
    if (context.mounted) {
      await showDialog<void>(
        context: context,
        builder: (ctx) => AlertDialog(
          content: Text(translate('rev-diagnostics-error')),
          actions: [
            TextButton(
                onPressed: () => Navigator.pop(ctx),
                child: Text(translate('OK'))),
          ],
        ),
      );
    }
  }
}
