import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter_hbb/common.dart' show AndroidAppContent;
import 'package:flutter_test/flutter_test.dart';

void main() {
  testWidgets('Android size-one input keeps the original pointer sequence',
      (tester) async {
    final events = <PointerEvent>[];
    var taps = 0;
    await tester.pumpWidget(MediaQuery(
      data: const MediaQueryData(),
      child: AndroidAppContent(
        child: Listener(
          onPointerDown: events.add,
          onPointerMove: events.add,
          onPointerUp: events.add,
          child: GestureDetector(
            onTap: () => taps++,
            child: const ColoredBox(color: Colors.black),
          ),
        ),
      ),
    ));
    const start = Offset(120, 200);
    const delta = Offset(1, 1);
    for (final size in [1.0, 0.1]) {
      final pointer = TestPointer(1);
      await tester.sendEventToBinding(pointer.down(start).copyWith(size: size));
      await tester.pump(const Duration(milliseconds: 60));
      await tester
          .sendEventToBinding(pointer.move(start + delta).copyWith(size: size));
      await tester.sendEventToBinding(pointer.up().copyWith(size: size));
      await tester.pumpAndSettle();
      expect(events.map((e) => e.pointer).toSet(), hasLength(1));
      expect(events, [
        isA<PointerDownEvent>(),
        isA<PointerMoveEvent>(),
        isA<PointerUpEvent>()
      ]);
      events.clear();
    }
    expect(taps, 2);
  });

  testWidgets('two real Android touches stay distinct through cancellation',
      (tester) async {
    final active = <int>{};
    await tester.pumpWidget(MediaQuery(
      data: const MediaQueryData(),
      child: AndroidAppContent(
        child: Listener(
          onPointerDown: (e) => active.add(e.pointer),
          onPointerCancel: (e) => active.remove(e.pointer),
          onPointerUp: (e) => active.remove(e.pointer),
          child: const ColoredBox(color: Colors.black),
        ),
      ),
    ));
    final left = TestPointer(11);
    final right = TestPointer(12);
    await tester.sendEventToBinding(
        left.down(const Offset(75, 100)).copyWith(size: 1.0));
    await tester.sendEventToBinding(
        right.down(const Offset(275, 100)).copyWith(size: 1.0));
    expect(active, {11, 12});
    await tester.sendEventToBinding(left.cancel().copyWith(size: 1.0));
    expect(active, {12});
    await tester.sendEventToBinding(right.up().copyWith(size: 1.0));
    expect(active, isEmpty);
  });
}
