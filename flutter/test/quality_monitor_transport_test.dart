import 'package:auto_size_text/auto_size_text.dart';
import 'package:flutter/material.dart';
import 'package:flutter_hbb/common.dart';
import 'package:flutter_hbb/common/widgets/overlay.dart';
import 'package:flutter_hbb/models/model.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:uuid/uuid.dart';

final _sessionId = UuidValue('00000000-0000-0000-0000-000000000000');

class _FakeFFI implements FFI {
  @override
  UuidValue get sessionId => _sessionId;

  @override
  late final FfiModel ffiModel = FfiModel(WeakReference(this));

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

class _VisibleMonitor extends QualityMonitorModel {
  _VisibleMonitor() : super(WeakReference(_FakeFFI()));
  @override
  bool get show => true;
}

void main() {
  testWidgets('native quality overlay keeps the upstream rows during games',
      (tester) async {
    final model = _VisibleMonitor();
    model.updateQualityStatus(
        {'playback': '97|0|12', 'delay': '41', 'game': '30 FPS · SW'});
    model.data.fps = '30';
    await tester.pumpWidget(MaterialApp(home: QualityMonitor(model)));
    final rows = tester.widgetList<AutoSizeText>(find.byType(AutoSizeText));
    expect(rows.map((text) => text.data).join(' '),
        'Speed - FPS 30 Delay 41ms Target Bitrate -kb Codec - Chroma -');
    model.data.fps = '0';
    model.updateQualityStatus({'delay': '42'});
    await tester.pump();
    expect(find.text('0ms'), findsOneWidget);
  });

  test('separate media and control delay and clear old route metrics', () {
    final ffi = _FakeFFI();
    final model = QualityMonitorModel(WeakReference(ffi));
    model.updateQualityStatus({
      'playback': '97|0|12',
      'delay': '41',
      'game': '30 FPS · SW',
    });
    expect(model.data.mediaRtt, '97 ms');
    expect(model.data.decodeQueue, '0 / 12 ms');
    expect(model.data.delay, '41');
    expect(model.data.game, '30 FPS · SW');
    model.updateQualityStatus({'playback': '-|-|-', 'game': 'standard'});
    expect(model.data.delay, '41');
    expect(model.data.mediaRtt, isNull);
    expect(model.data.decodeQueue, isNull);
    expect(model.data.game, isNull);
  });

  test('the quality monitor names the WebRTC transport only on web', () {
    final ffi = _FakeFFI();
    ffi.ffiModel.cachedPeerData.streamType = 'WebRTC';
    final model = QualityMonitorModel(WeakReference(ffi));
    // Off the web the session tab's tooltip already names the transport.
    expect(isWeb, isFalse);
    expect(model.webrtcTransport, isNull);
  });
}
