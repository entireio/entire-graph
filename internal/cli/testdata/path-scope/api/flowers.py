from shared import Pack


def Distill():
    return "amber-pollen"


def CollectNectar():
    return Pack(Distill())


def Hive():
    return CollectNectar()


def Harvest():
    return "amber-pollen"
