import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_hbb/common/widgets/rev_notice.dart';

void main() {
  for (final choice in ['decline', 'allow', 'retry']) {
    testWidgets('Rev consent $choice', (tester) async {
      final saved = <bool>[];
      var fail = choice == 'retry';
      tester.view.physicalSize = const Size(320, 480);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);
      await tester.pumpWidget(MaterialApp(
        home: Builder(builder: (context) {
          return TextButton(
              onPressed: () => showDialog<void>(
                  context: context,
                  barrierDismissible: false,
                  builder: (_) => RevNotice(
                        label: (s) => s,
                        save: (value) async {
                          if (fail) throw StateError('IPC');
                          saved.add(value);
                        },
                      )),
              child: const Text('show'));
        }),
      ));
      await tester.tap(find.text('show'));
      await tester.pumpAndSettle();
      expect(find.text('Diagnostics and improvement'), findsOneWidget);
      expect(find.text('rev-diagnostics-intro'), findsOneWidget);
      expect(find.text('rev-diagnostics-privacy'), findsOneWidget);
      await tester.tap(find.byIcon(Icons.help_outline));
      await tester.pumpAndSettle();
      expect(find.text('rev-diagnostics-prompt-tip'), findsOneWidget);
      expect(saved, isEmpty);
      await tester.tapAt(const Offset(1, 1));
      await tester.pumpAndSettle();
      expect(find.byType(RevNotice), findsOneWidget);
      expect(saved, isEmpty);
      await tester.tap(
          find.text(choice == 'decline' ? "Don't upload" : 'Allow uploads'));
      await tester.pumpAndSettle();
      if (fail) {
        expect(saved, isEmpty);
        expect(find.text('rev-diagnostics-error'), findsOneWidget);
        fail = false;
        await tester.tap(find.text("Don't upload"));
        await tester.pumpAndSettle();
      }
      expect(saved, [choice == 'allow']);
      expect(find.byType(RevNotice), findsNothing);
    });
  }
}
