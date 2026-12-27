import 'package:flutter_hbb/common.dart';
import 'package:flutter_hbb/consts.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('Rev defaults enable six transports and keep WebRTC opt-in', () {
    for (final key in [
      kOptionAllowAdaptiveVideo,
      kOptionEnableTcpPunch,
      kOptionEnableUdpPunch,
      kOptionEnableIpv6Punch,
      kOptionEnableQuicRelay,
      kOptionEnableBackupConnection,
      kOptionEnableWebrtc,
    ]) {
      expect(option2bool(key, ''), key != kOptionEnableWebrtc, reason: key);
      expect(option2bool(key, 'N'), isFalse, reason: key);
      expect(option2bool(key, 'Y'), isTrue, reason: key);
    }
    for (final key in [kOptionAllowAdaptiveVideo, kOptionEnableWebrtc]) {
      expect(bool2option(key, true), 'Y');
      expect(bool2option(key, false), 'N');
    }
  });
}
