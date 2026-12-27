import 'dart:ui' show PointerDeviceKind;

import 'package:flutter/material.dart';
import 'package:flutter_hbb/common/widgets/keyboard_shortcuts/page_body.dart';
import 'package:flutter_hbb/generated_bridge.dart';
import 'package:flutter_hbb/common/widgets/option_help.dart';
import 'package:flutter_hbb/models/platform_model.dart';
import 'package:flutter_test/flutter_test.dart';

class _Binding extends Fake implements RustdeskImpl {
  @override
  String translate(
          {required String name, required String locale, dynamic hint}) =>
      name;
}

void main() {
  setUp(() => platformFFI.setBindingForTesting(_Binding()));

  test('Privacy hints identify the implementation, including old Windows hosts',
      () {
    expect(privacyHelpKey('privacy_mode_impl_mag'), 'privacy-overlay-help');
    expect(privacyHelpKey('privacy_mode_impl_exclude_from_capture'),
        'privacy-overlay-help');
    expect(privacyHelpKey('privacy_mode_impl_virtual_display'),
        'privacy-virtual-help');
    expect(privacyHelpKey('privacy_mode_impl_linux'), 'privacy-linux-help');
    expect(privacyHelpKey('unknown'), isNull);
  });

  for (final kind in [PointerDeviceKind.mouse, PointerDeviceKind.touch]) {
    testWidgets('Reading routing help does not toggle the option with $kind',
        (tester) async {
      var toggles = 0;
      await tester.pumpWidget(MaterialApp(
        home: Scaffold(
          body: Center(
            child: GestureDetector(
              onTap: () => toggles++,
              child: const Row(mainAxisSize: MainAxisSize.min, children: [
                Text('Allow adaptive routing'),
                InfoTooltipIcon(tipKey: 'adaptive-video-tip'),
              ]),
            ),
          ),
        ),
      ));
      final tap = await tester.startGesture(
          tester.getCenter(find.byIcon(Icons.help_outline)),
          kind: kind);
      await tap.up();
      await tester.pumpAndSettle();
      expect(toggles, 0);
      expect(find.text('adaptive-video-tip'), findsOneWidget);
      await tester.tap(find.text('Allow adaptive routing'));
      await tester.pumpAndSettle();
      expect(toggles, 1);
    });
  }
}
