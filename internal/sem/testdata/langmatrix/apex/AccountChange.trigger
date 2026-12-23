trigger AccountChange on Account (before insert, before update) {
    Handler.applyChanges(Trigger.new);
}
