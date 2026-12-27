import 'dart:async';
import 'dart:convert';

import 'package:flutter_hbb/mobile/soft_input_queue.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('edits retain order when a bridge call stalls', () async {
    final queue = SoftInputQueue((_) async => fail('unexpected key'));
    final slow = Completer<void>();
    final sent = <String>[];
    final done = queue.send(() async {
      await slow.future;
      sent.add('r');
    });
    await queue.send(() async => sent.add('o'));
    await queue.send(() async => sent.add('paste'));
    await queue.send(() async => sent.add('backspace'));
    expect(sent, isEmpty);
    slow.complete();
    await done;
    expect(sent, ['r', 'o', 'paste', 'backspace']);
  });

  test('a closed page never sends queued or subsequent input', () async {
    final queue = SoftInputQueue((_) async => fail('unexpected key'));
    final slow = Completer<void>();
    final done = queue.send(() => slow.future);
    await queue.send(() async => fail('late edit'));
    queue.close();
    slow.complete();
    await done;
    await queue.send(() async => fail('closed page'));
  });

  test('hardware keys do not overtake text or wait for a full batch', () async {
    final slow = Completer<void>();
    final sent = <Object>[];
    final queue = SoftInputQueue((keys) async {
      sent.add(jsonDecode(keys));
      if (sent.length == 1) await slow.future;
    });
    final down = AndroidKey.legacy('a', true, false,
        alt: true, ctrl: false, shift: true, command: false);
    final up = AndroidKey.hid('', 4, 2, false);
    final done = queue.sendKey(down);
    expect(sent, hasLength(1));
    for (var i = 0; i < 17; i++) {
      await queue.sendKey(up);
    }
    await queue.send(() async => sent.add('text'));
    await queue.sendKey(down);
    await queue.sendKey(up);
    slow.complete();
    await done;
    final a = {
      'legacy': ['a', true, false, true, false, true, false]
    };
    final b = {
      'hid': ['', 4, 2, false]
    };
    expect(sent, [
      [a],
      List.filled(16, b),
      [b],
      'text',
      [a, b]
    ]);
  });

  test('full queue preserves releases and accepted input', () async {
    final slow = Completer<void>();
    final sent = <String>[];
    final queue = SoftInputQueue((data) async => sent.add(data));
    final done = queue.send(() => slow.future);
    for (var i = 0; i < 128; i++) {
      await queue.send(() async => sent.add('edit'));
    }
    await expectLater(
        queue.sendKey(AndroidKey.hid('a', 4, 2, true)), throwsStateError);
    await queue.sendKey(AndroidKey.hid('', 4, 2, false));
    slow.complete();
    await done;
    expect(sent, [...List.filled(128, 'edit'), '[{"hid":["",4,2,false]}]']);
  });

  test('bridge failure discards queued input and permits recovery',
      () async {
    final queue = SoftInputQueue((_) async => fail('unexpected key'));
    final slow = Completer<void>();
    final done = queue.send(() => slow.future);
    await queue.send(() async => fail('late command'));
    slow.completeError(StateError('unavailable'));
    await expectLater(done, throwsStateError);
    var count = 0;
    await queue.send(() async {
      count++;
    });
    expect(count, 1);
  });
}
