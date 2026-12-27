import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:media_kit/media_kit.dart';
import 'package:path_provider/path_provider.dart';

import 'api/echo_controller.dart';
import 'ui/pages/home_page.dart';
import 'ui/theme/echo_theme.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  MediaKit.ensureInitialized();
  runApp(const ProviderScope(child: EchoApp()));
}

class EchoApp extends ConsumerStatefulWidget {
  const EchoApp({super.key});

  @override
  ConsumerState<EchoApp> createState() => _EchoAppState();
}

class _EchoAppState extends ConsumerState<EchoApp> {
  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) async {
      final dir = await getApplicationDocumentsDirectory();
      await ref.read(echoControllerProvider).bootstrap('${dir.path}/qqectomy_core');
    });
  }

  @override
  Widget build(BuildContext context) => MaterialApp(
    title: 'QQectomy',
    debugShowCheckedModeBanner: false,
    theme: EchoTheme.light(),
    darkTheme: EchoTheme.dark(),
    home: const HomePage(),
  );
}
