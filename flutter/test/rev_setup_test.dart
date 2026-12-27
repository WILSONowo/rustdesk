import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_hbb/common/widgets/server_setup_link.dart';
import 'package:flutter_hbb/desktop/pages/connection_page.dart';
import 'package:flutter_hbb/generated_bridge.dart';
import 'package:flutter_hbb/models/platform_model.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:get/get.dart';

class _Binding extends Fake implements RustdeskImpl {
  bool needsServer = true;
  int state = 1;

  @override
  String translate({required String name, required String locale, dynamic hint}) =>
      name;

  @override
  bool isIncomingOnly({dynamic hint}) => false;

  @override
  Future<bool> mainIsUsingPublicServer({dynamic hint}) async => needsServer;

  @override
  Future<String> mainGetConnectStatus({dynamic hint}) async =>
      '{"status_num":$state,"video_conn_count":0}';
}

void main() {
  testWidgets('Setup link appears only when no ID server is set',
      (tester) async {
    final ffi = _Binding();
    platformFFI.setBindingForTesting(ffi);
    final stopped = Get.put(false.obs, tag: 'stop-service');
    final urls = <String>[];
    const channel = MethodChannel('plugins.flutter.io/url_launcher');
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(channel, (call) async {
      urls.add(call.arguments['url'] as String);
      return true;
    });
    addTearDown(() {
      messenger.setMockMethodCallHandler(channel, null);
      Get.reset();
    });
    await tester.pumpWidget(const MaterialApp(
      home: Scaffold(body: OnlineStatusWidget()),
    ));
    Future<void> refresh() async {
      await tester.pump(const Duration(seconds: 1));
      await tester.pump();
    }

    await refresh();
    expect(find.text('not_ready_status'), findsOneWidget);
    final link = find.text('Configure a relay server');
    expect(tester.widget<Text>(link).style?.decoration, TextDecoration.underline);
    expect(urls, isEmpty);
    await tester.tap(link);
    await tester.pump();
    expect(urls, ['https://remote.neko-arc.top/']);

    ffi.needsServer = false;
    await refresh();
    expect(find.text('Ready'), findsOneWidget);
    expect(find.byType(ServerSetupLink), findsNothing);
    ffi.state = -1;
    await refresh();
    expect(find.text('not_ready_status'), findsOneWidget);
    expect(link, findsNothing);
    ffi.needsServer = true;
    stopped.value = true;
    await refresh();
    expect(find.text('Service is not running'), findsOneWidget);
    expect(link, findsNothing);
    expect(urls, hasLength(1));
    await tester.pumpWidget(const SizedBox.shrink());
  });
}
