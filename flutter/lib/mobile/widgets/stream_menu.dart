import 'package:flutter/material.dart';
import '../../common/widgets/dialog.dart';
import '../../common/widgets/toolbar.dart';
import '../../models/model.dart';
import '../../models/platform_model.dart';
import 'stream_preferences.dart';

List<Widget> qualityChoices(FFI ffi, String id, List<TRadioMenu<String>> rows) {
  if (rows.isEmpty) return [];
  final pref = StreamPreference<String>(ffi, rows.first.groupValue, (v) async {
    await bind.sessionSetImageQuality(sessionId: ffi.sessionId, value: v);
  },
      () async =>
          await bind.sessionGetImageQuality(sessionId: ffi.sessionId) ?? '');
  return [
    for (final e in rows)
      StreamChoice<String>(
          preference: pref,
          option: e.value,
          title: e.child,
          group: (v) => v,
          onTap: e.onChanged == null
              ? null
              : () {
                  if (e.value != 'custom') {
                    pref.select(e.value);
                  } else {
                    pref.edit((current) async {
                      if (current != 'custom') await pref.select('custom');
                      if (pref.value == 'custom') {
                        await customImageQualityDialog(ffi.sessionId, id, ffi);
                      }
                      return null;
                    });
                  }
                }),
  ];
}

List<Widget> frameChoices(FFI ffi, int initial, List<TRadioMenu<String>> rows) {
  final pref = StreamPreference<int>(
      ffi,
      initial,
      (fps) => selectFrameRate(ffi, fps),
      () async =>
          int.tryParse(await bind.sessionGetOption(
                  sessionId: ffi.sessionId, arg: 'rev-fps-limit') ??
              '') ??
          0);
  return [
    for (final e in rows)
      StreamChoice<int>(
          preference: pref,
          option: e.value,
          title: e.child,
          group: rateGroup,
          onTap: () {
            if (e.value == 'custom') {
              pref.edit((current) => chooseFrameRate(ffi, current));
            } else {
              pref.select(int.parse(e.value));
            }
          }),
  ];
}
