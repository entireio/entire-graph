/datum/ledger
    parent_type = /datum/account
    verb/show()
        double(2)
/datum/ledger/proc/double(n)
    return add(n) + add(n)
