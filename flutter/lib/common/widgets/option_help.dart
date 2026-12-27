import 'package:flutter/material.dart';
import 'package:flutter_hbb/common.dart';
import 'package:flutter_hbb/consts.dart';

import 'keyboard_shortcuts/page_body.dart' show InfoTooltipIcon;

String? privacyHelpKey(String implementation) {
  switch (implementation) {
    case kPrivacyModeImplMag:
    case kPrivacyModeImplExcludeFromCapture:
      return 'privacy-overlay-help';
    case 'privacy_mode_impl_virtual_display':
      return 'privacy-virtual-help';
    case 'privacy_mode_impl_linux':
      return 'privacy-linux-help';
    default:
      return null;
  }
}

Widget optionHelpLabel(String label, String? tipKey,
    {TextStyle? style, TextOverflow? overflow}) {
  final text = Text(translate(label), style: style, overflow: overflow);
  if (tipKey == null) return text;
  return Row(
    mainAxisSize: MainAxisSize.min,
    children: [
      Flexible(child: text),
      InfoTooltipIcon(tipKey: tipKey),
    ],
  );
}
