import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../../ffi/cmd.dart';
import '../../ffi/echo_core_client.dart';
import 'ai_context.dart';
import 'ai_models.dart';
import 'ai_session.dart';

final botManagerProvider = Provider<BotManager?>((ref) {
  final (account, _) = ref.watch(
    echoControllerProvider.select(
      (c) => (
        c.initialized && !c.appLocked ? c.identity?.pubkeyHex : null,
        c.accountGeneration,
      ),
    ),
  );
  if (account == null || account.isEmpty) return null;
  final manager = BotManager(
    EchoBotManagerGateway(ref.read(echoControllerProvider), account),
  );
  ref.onDispose(manager.dispose);
  return manager;
});

final botAppLockEnabledProvider = Provider<bool>(
  (ref) => ref.watch(echoControllerProvider.select((c) => c.appLockEnabled)),
);

final botChatsProvider = Provider.autoDispose<List<EchoConversation>>((ref) {
  final ctrl = ref.watch(echoControllerProvider);
  final friends = {
    for (final c in ctrl.contacts)
      if (!c.isBot && c.trustState == 'mutual' && c.pubkeyHex != null)
        c.pubkeyHex!,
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

class EchoBotManagerGateway implements BotManagerGateway {
  final EchoController _ctrl;
  final int _generation;
  @override
  final String account;

  EchoBotManagerGateway(this._ctrl, this.account)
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
  Stream<EchoBotRequest> get requests => _ctrl.botRequests;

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
  Future<List<HostedBot>> listBots() async {
    final raw = await _command(Cmd.listBots) as List<dynamic>;
    return raw
        .whereType<Map<String, dynamic>>()
        .map(HostedBot.fromJson)
        .toList(growable: false);
  }

  @override
  Future<HostedBot> createBot({
    required String name,
    String bio = '',
    String role = '',
    Map<String, dynamic> modelConfig = const <String, dynamic>{},
  }) async {
    final raw =
        await _command(Cmd.createBot, <String, dynamic>{
              'name': name,
              'bio': bio,
              'role': role,
              'model_config': modelConfig,
            })
            as Map<String, dynamic>;
    return HostedBot.fromJson(raw);
  }

  @override
  Future<HostedBot> saveBot(HostedBot bot) async {
    final raw =
        await _command(Cmd.saveBot, <String, dynamic>{
              'bot_pubkey': bot.pubkeyHex,
              'config': bot.toSavePayload(),
            })
            as Map<String, dynamic>;
    return HostedBot.fromJson(raw);
  }

  @override
  Future<void> deleteBot(String botPubkey) async {
    await _command(Cmd.deleteBot, <String, dynamic>{'bot_pubkey': botPubkey});
  }

  @override
  Future<HostedBot> setBotAvatar(
    String botPubkey,
    String dataB64, {
    String? filePath,
  }) async {
    final raw =
        await _command(Cmd.setBotAvatar, <String, dynamic>{
              'bot_pubkey': botPubkey,
              'data_b64': dataB64,
              'file_path': ?filePath,
            })
            as Map<String, dynamic>;
    return HostedBot.fromJson(raw);
  }

  @override
  Future<HostedBot> clearBotAvatar(String botPubkey) async {
    final raw =
        await _command(Cmd.clearBotAvatar, <String, dynamic>{
              'bot_pubkey': botPubkey,
            })
            as Map<String, dynamic>;
    return HostedBot.fromJson(raw);
  }

  @override
  Future<String> exportBotNsec(
    String botPubkey, {
    required bool confirm,
    String? pin,
  }) async {
    final raw =
        await _command(Cmd.exportBotNsec, <String, dynamic>{
              'bot_pubkey': botPubkey,
              'confirm': confirm,
              'pin': ?pin,
            })
            as Map<String, dynamic>;
    return (raw['nsec'] ?? '') as String;
  }

  @override
  Future<void> resetBots() async {
    await _command(Cmd.resetBots);
  }

  @override
  Future<void> clearContext(String botPubkey) async {
    await _command(Cmd.clearBotContext, {'bot_pubkey': botPubkey});
  }

  @override
  Future<BotInvocation> begin(EchoBotRequest req) async {
    final raw = await _command(Cmd.beginBotRequest, <String, dynamic>{
      'bot_pubkey': req.botPubkey,
      'conversation_id': req.conversationId,
      'message_id': req.messageId,
    });
    return BotInvocation.fromCore(raw);
  }

  @override
  Future<bool> reply(EchoBotRequest req, String requestId, String body) async {
    // 先订阅再发命令，避免快速失败或成功的回执早于命令返回。
    final result = Completer<String?>();
    final subscription = _ctrl.botReplyResults.listen(
      (event) {
        if (event['bot_pubkey'] == req.botPubkey &&
            event['request_id'] == requestId &&
            !result.isCompleted) {
          result.complete(event['error'] as String?);
        }
      },
      onDone: () {
        if (!result.isCompleted) result.complete('账号已关闭');
      },
    );
    try {
      final raw = await _command(Cmd.botReply, <String, dynamic>{
        'bot_pubkey': req.botPubkey,
        'conversation_id': req.conversationId,
        'message_id': req.messageId,
        'request_id': requestId,
        'reply': body,
      });
      if (raw is! Map || raw['message_id'] != requestId) {
        throw const AiFailure('Bot 回复标识不匹配');
      }
      if (raw['pending'] != true) return false;
      final error = await result.future.timeout(
        const Duration(seconds: 75),
        onTimeout: () => '中继确认超时，回复可能已送达',
      );
      if (!active) throw const AiFailure('账号已切换或锁定');
      if (error != null) throw AiFailure(error);
      return true;
    } finally {
      await subscription.cancel();
    }
  }
}
