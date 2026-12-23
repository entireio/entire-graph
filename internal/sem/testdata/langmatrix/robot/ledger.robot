*** Settings ***
Resource    math.resource
Library     Collections

*** Test Cases ***
Ledger Balance
    ${sum}=    Double_Value    2
    Should Be Equal As Numbers    ${sum}    4
