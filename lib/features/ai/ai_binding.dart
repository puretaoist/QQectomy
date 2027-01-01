import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../../ffi/cmd.dart';
import '../../ffi/echo_core_client.dart';
import 'ai_models.dart';
import 'ai_session.dart';

final botSessionProvider = Provider<BotSession?>((ref) {
  final (account, _) = ref.watch(
    echoControllerProvider.select(
      (c) => (
        c.initialized && !c.appLocked ? c.identity?.pubkeyHex : null,
        c.accountGeneration,
      ),
    ),
  );
  if (account == null || account.isEmpty) return null;
  final session = BotSession(
    EchoBotGateway(ref.read(echoControllerProvider), account),
  );
  ref.onDispose(session.dispose);
  return session;
});

final botChatsProvider = Provider.autoDispose<List<EchoConversation>>((ref) {
  final ctrl = ref.watch(echoControllerProvider);
  final friends = {
    for (final c in ctrl.contacts)
      if (c.trustState == 'mutual' && c.pubkeyHex != null) c.pubkeyHex!,
  };
  return ctrl.acceptedConversations
      .where(
        (c) =>
            c.requestState == 'accepted' &&
            !c.leftOrRemoved &&
            !c.isSavedMessages &&
            c.preferredRoute != RoutePreference.forceEmail &&
            (c.kind == ConversationKind.group
                ? !c.hasEmail && c.members.contains(ctrl.identity?.pubkeyHex)
                : friends.contains(c.peerPubkey)),
      )
      .toList();
});

class EchoBotGateway implements BotGateway {
  final EchoController _ctrl;
  final int _generation;
  @override
  final String account;

  EchoBotGateway(this._ctrl, this.account)
    : _generation = _ctrl.accountGeneration;

  @override
  bool get active =>
      _ctrl.accountGeneration == _generation &&
      _ctrl.identity?.pubkeyHex == account &&
      !_ctrl.appLocked;
  @override
  bool get requiresProxy =>
      _ctrl.p2pStatus.strictProxyPrivacy || _ctrl.nostrProxy.isNotEmpty;
  @override
  Stream<EchoMessage> get incoming => _ctrl.incomingMessages;

  Future<dynamic> _command(String command, [CoreArgs args = const {}]) async {
    if (!active) throw const AiFailure('账号不可用');
    final result = await _ctrl.client.command(command, {
      ...args,
      'account': account,
    });
    if (!active) throw const AiFailure('账号已切换或锁定');
    return result;
  }

  @override
  Future<AiConfig?> load() async {
    final data = await _command(Cmd.loadAiState) as CoreArgs?;
    return data == null || data.isEmpty ? null : AiConfig.fromJson(data);
  }

  @override
  Future<void> save(AiConfig? config) async {
    await _command(Cmd.saveAiState, {
      'data': config?.toJson() ?? <String, dynamic>{},
    });
  }

  Future<dynamic> _message(EchoMessage source, [String? reply]) =>
      _command(Cmd.botMessage, {
        'conversation_id': source.conversationId,
        'message_id': source.id,
        'reply': ?reply,
      });

  @override
  Future<bool> authorize(EchoMessage source) async =>
      await _message(source) == true;

  @override
  Future<void> reply(EchoMessage source, String body) async {
    final result = await _message(source, body) as CoreArgs;
    _ctrl.recordOutgoing(EchoMessage.fromJson(result), generation: _generation);
  }
}
