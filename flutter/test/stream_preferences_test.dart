import 'package:flutter_hbb/common/widgets/session_edits.dart';
import 'dart:async';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_hbb/mobile/widgets/stream_preferences.dart';

void main() {
  test('unknown or revoked color never stays checked', () {
    for (final state in [null, '', '0:1', '4:', '1:2']) {
      final choice = ColorChoice.read(state);
      expect(choice.available || choice.checked, isFalse);
    }
    final ready = ColorChoice.read('5:0');
    expect(ready.available, isTrue);
    expect(ready.checked, isFalse);
    expect(ready.request(true), '5:1');
    expect(ColorChoice.read('5:1').checked, isTrue);
    expect(ColorChoice.read('6:0').checked, isFalse);
  });
  testWidgets('mobile remote quality and FPS remain independent', (t) async {
    final session = Object();
    var stored = 0;
    var edits = 0;
    var qualityEdits = 0;
    var savedQuality = 'custom';
    final writes = <int>[];
    final q = StreamPreference<String>(session, savedQuality, (v) async {
      savedQuality = v;
    }, () async => savedQuality);
    StreamPreference<int> load() =>
        StreamPreference<int>(session, stored, (v) async {
          await Future<void>.delayed(const Duration(milliseconds: 15));
          writes.add(v);
          stored = v;
        }, () async => stored);
    var p = load();
    Widget build() => MaterialApp(
        home: Scaffold(
            body: Builder(
                builder: (context) => Column(children: [
                      StreamChoice<String>(
                          preference: q,
                          option: 'custom',
                          title: const Text('Quality'),
                          group: (v) => v,
                          onTap: () => q.edit((_) async {
                                qualityEdits++;
                                return null;
                              })),
                      for (final v in [0, 30, 60, 90, 120, 144])
                        StreamChoice<int>(
                            preference: p,
                            option: '$v',
                            title: Text('$v'),
                            group: rateGroup,
                            onTap: () => p.select(v)),
                      StreamChoice<int>(
                          preference: p,
                          option: 'custom',
                          title: const Text('FPS'),
                          group: rateGroup,
                          onTap: () => p.edit((_) {
                                edits++;
                                return showDialog<int>(
                                    context: context,
                                    builder: (ctx) => SimpleDialog(children: [
                                          TextButton(
                                              onPressed: () =>
                                                  Navigator.pop(ctx, 75),
                                              child: const Text('75')),
                                          TextButton(
                                              onPressed: () =>
                                                  Navigator.pop(ctx),
                                              child: const Text('cancel')),
                                        ]));
                              })),
                    ]))));
    Future<void> tap(Finder f) async {
      await t.tap(f);
      await t.pumpAndSettle();
    }

    void check(int value) {
      final tiles = t
          .widgetList<RadioListTile<String>>(find.byType(RadioListTile<String>))
          .skip(1);
      expect(tiles.where((e) => e.value == e.groupValue).single.value,
          rateGroup(value));
      expect(stored, value);
      expect(savedQuality, 'custom');
    }

    await t.pumpWidget(build());
    check(0);
    await tap(find.text('Quality'));
    await tap(find.byType(Radio<String>).first);
    await tap(find.byType(RadioListTile<String>).first);
    expect(qualityEdits, 3);
    for (final v in [30, 60, 90, 120, 144]) {
      await tap(find.text('$v'));
      check(v);
    }
    await tap(find.text('FPS'));
    await tap(find.text('75'));
    check(75);
    await tap(find.byType(Radio<String>).last);
    await tap(find.text('cancel'));
    await tap(find.byType(RadioListTile<String>).last);
    await tap(find.text('75'));
    expect(edits, 3);
    check(75);
    await t.binding.setSurfaceSize(const Size(840, 510));
    addTearDown(() => t.binding.setSurfaceSize(null));
    await t.pumpWidget(build());
    check(75);
    await t.pumpWidget(const SizedBox());
    p = load();
    await t.pumpWidget(build());
    check(75);
    await tap(find.text('0'));
    check(0);
    for (final v in [120, 30, 90, 60]) {
      await t.tap(find.text('$v'));
      await t.pump(const Duration(milliseconds: 2));
    }
    await t.pumpAndSettle();
    check(60);
    expect(writes.last, 60);
  });
  test('failed writes read back and later changes win', () async {
    var fps = 30;
    final session = Object();
    final p = StreamPreference<int>(session, 30, (v) async {
      if (v == 120) throw StateError('unavailable');
      fps = v;
    }, () async => fps);
    await p.select(120);
    expect(p.value, 30);
    p.select(90);
    p.select(75);
    await StreamPreference.settle(session);
    expect(fps, 75);
    expect(p.value, 75);
  });

  test('closing slider keeps last drag and preserves a later preset', () async {
    final draft = SliderDraft();
    draft.change(25);
    draft.change(80);
    final last = draft.take();
    expect(last, 80);
    expect(draft.take(), isNull);
    final owner = Object(), other = Object();
    final events = <String>[];
    final gate = Completer<void>();
    SessionEdits.run(owner, () async {
      await gate.future;
      events.add('custom $last');
    });
    SessionEdits.run(owner, () async {
      events.add('balanced');
    });
    await SessionEdits.run(other, () async {
      events.add('other');
    });
    expect(events, ['other']);
    gate.complete();
    await SessionEdits.settle(owner);
    expect(events, ['other', 'custom 80.0', 'balanced']);
    await expectLater(
        SessionEdits.run(owner, () async => throw StateError('write')),
        throwsStateError);
    await SessionEdits.run(owner, () async {
      events.add('next');
    });
    expect(events.last, 'next');
  });
  test('true color follows the active codec', () {
    for (final name in [null, '', 'H264', 'H265', 'VP8']) {
      expect(supportsTrueColor(name), isFalse);
    }
    expect(supportsTrueColor('H265', rext: true), isTrue);
    expect(supportsTrueColor('H264', rext: true), isFalse);
    expect(supportsTrueColor('H264', avc: true), isTrue);
    expect(supportsTrueColor('VP9'), isTrue);
    expect(supportsTrueColor('av1'), isTrue);
  });
}
