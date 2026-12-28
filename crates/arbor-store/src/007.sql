-- Checkouts are named by volume UUID instead of device number. Only a mounted
-- folder can reveal its volume, so each checkout moves its own rows when it is
-- next opened. The version stops an earlier build from reading the new names.
SELECT 1;
