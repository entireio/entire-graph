Feature: Ledger balances
  Scenario: Post an entry
    Given an empty ledger
    When I post 10
    Then the balance is 10

  Rule: Display amounts with two decimal places
    Scenario Outline: Show a total
      Given a balance of <amount>
      Then the display reads "<total>"

      Examples:
        | amount | total |
        | 10     | 10.00 |
