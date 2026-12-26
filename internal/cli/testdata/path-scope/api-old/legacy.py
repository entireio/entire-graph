from api.flowers import CollectNectar


def LegacyWorker():
    return CollectNectar()


def Harvest():
    return "amber-pollen"


def Worker():
    return LegacyWorker()
