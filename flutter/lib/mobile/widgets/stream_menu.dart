import '../../common/widgets/session_edits.dart';
import '../../common.dart';
import '../../consts.dart';
import 'package:flutter/material.dart';
import '../../common/widgets/dialog.dart';
import '../../common/widgets/toolbar.dart';
import '../../models/model.dart';
import '../../models/platform_model.dart';
import 'stream_preferences.dart';

List<Widget> qualityChoices(FFI ffi, String id, List<TRadioMenu<String>> rows) {
  if (rows.isEmpty) return [];
  final sid = ffi.sessionId;
  final pref = StreamPreference<String>(ffi, rows.first.groupValue, (v) async {
    await setSessionQuality(ffi, sid, v);
  }, () async => await bind.sessionGetImageQuality(sessionId: sid) ?? '');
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
                      if (pref.value == 'custom' &&
                          sid == ffi.sessionId &&
                          !ffi.closed) {
                        await customImageQualityDialog(ffi.sessionId, id, ffi);
                      }
                      return null;
                    });
                  }
                }),
  ];
}

List<Widget> frameChoices(FFI ffi, int initial, List<TRadioMenu<String>> rows) {
  final sid = ffi.sessionId;
  final pref = StreamPreference<int>(ffi, initial, (fps) async {
    if (sid == ffi.sessionId && !ffi.closed) await selectFrameRate(ffi, fps);
  },
      () async =>
          int.tryParse(await bind.sessionGetOption(
                  sessionId: sid, arg: 'rev-fps-limit') ??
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

List<Widget> sessionRadios(FFI ffi, List<TRadioMenu<String>> rows,
    {Widget? customScale}) {
  if (rows.isEmpty) return [];
  final sid = ffi.sessionId;
  final isStyle = rows.first.value == kRemoteViewStyleOriginal;
  final pref = StreamPreference<String>(ffi, rows.first.groupValue, (v) async {
    if (!ffi.closed && sid == ffi.sessionId) {
      await rows.firstWhere((row) => row.value == v).onChanged?.call(v);
    }
  }, () async {
    if (isStyle) return await bind.sessionGetViewStyle(sessionId: sid) ?? '';
    final codec = await bind.sessionGetOption(
        sessionId: sid, arg: kOptionCodecPreference);
    return codec == null || codec.isEmpty ? 'auto' : codec;
  });
  return [
    for (final row in rows)
      StreamChoice<String>(
          preference: pref,
          title: !isStyle && row.value == 'auto'
              ? ListenableBuilder(
                  listenable: ffi.qualityMonitorModel,
                  builder: (_, __) {
                    final codec = ffi.qualityMonitorModel.data.codecFormat;
                    final label = translate('Auto');
                    return Text(codec == null || codec.isEmpty
                        ? label
                        : '$label ($codec)');
                  })
              : row.child,
          option: row.value,
          group: (v) => v,
          onTap: row.onChanged == null ? null : () => pref.select(row.value)),
    if (customScale != null)
      ValueListenableBuilder<String>(
          valueListenable: pref,
          builder: (_, style, child) => style == kRemoteViewStyleCustom
              ? child!
              : const SizedBox.shrink(),
          child: customScale),
  ];
}

// Re-read actual session settings after each write and permission change.
class StreamToggles extends StatefulWidget {
  final FFI ffi;
  final String id;
  final bool desktopStream;
  const StreamToggles(this.ffi, this.id, {required this.desktopStream});

  @override
  State<StreamToggles> createState() => _StreamTogglesState();
}

class _StreamTogglesState extends State<StreamToggles> {
  late final _ffi = widget.ffi;
  late final _sid = _ffi.sessionId;
  int generation = 0;
  bool busy = false;
  List<TToggleMenu> cursors = [], options = [];

  @override
  void initState() {
    super.initState();
    _ffi.ffiModel.addListener(refresh);
    refresh();
  }

  @override
  void dispose() {
    _ffi.ffiModel.removeListener(refresh);
    super.dispose();
  }

  bool get current => mounted && !_ffi.closed && _sid == _ffi.sessionId;
  Future<void> refresh() async {
    final ticket = ++generation;
    await SessionEdits.settle(_ffi);
    if (!current || ticket != generation) return;
    final next = widget.desktopStream
        ? await toolbarCursor(context, widget.id, _ffi)
        : <TToggleMenu>[];
    if (!current || ticket != generation) return;
    final rows = await toolbarDisplayToggle(context, widget.id, _ffi);
    if (!current || ticket != generation) return;
    if (widget.desktopStream) {
      rows.insert(
          0,
          TToggleMenu(
              child: Text(translate('Lock canvas')),
              value: _ffi.canvasModel.locked,
              onChanged: (v) => _ffi.canvasModel.setLocked(v == true)));
    }
    setState(() {
      cursors = next;
      options = rows;
    });
  }

  Widget tile(TToggleMenu e) => CheckboxListTile(
      visualDensity: VisualDensity.compact,
      contentPadding: EdgeInsets.zero,
      title: e.child,
      value: e.value,
      onChanged: busy || e.onChanged == null
          ? null
          : (v) async {
              if (busy || !current || v == null || e.value == v) return;
              setState(() => busy = true);
              try {
                await SessionEdits.run(_ffi, () async {
                  if (current) await e.onChanged?.call(v);
                });
              } catch (_) {
                if (current) showToast(translate('Failed'));
              } finally {
                if (current) await refresh();
                if (mounted) setState(() => busy = false);
              }
            });

  @override
  Widget build(BuildContext context) =>
      Column(mainAxisSize: MainAxisSize.min, children: [
        ...cursors.map(tile),
        if (cursors.isNotEmpty) const Divider(),
        for (final e in options)
          if (e.isTrueColor)
            ListenableBuilder(
                listenable: _ffi.qualityMonitorModel,
                builder: (_, __) => tile(trueColorMenu(_ffi)))
          else
            tile(e),
      ]);
}
